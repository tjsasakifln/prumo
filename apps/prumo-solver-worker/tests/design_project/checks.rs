//! PRU-036 a PRU-045 no produto: verificações gravadas, motor em processo
//! separado e referências à mão. Coeficientes fictícios.
use super::*;
use prumo_mechanics::verification::{CheckState, Verification};
use std::f64::consts::PI;

pub fn check(host: &ProjectService, name: &str, kind: &str, value: Value) -> Uuid {
    put(host, "check", json!({"name":name,"kind":{kind:value}}))
}

fn second_order(base: LinearAnalysisOptions) -> LinearAnalysisOptions {
    LinearAnalysisOptions {
        second_order: Some(serde_json::from_value(json!({"formulation":"p_delta"})).unwrap()),
        ..base
    }
}

pub fn run_checks(
    host: &ProjectService,
    base: LinearAnalysisOptions,
    ids: &[Uuid],
) -> Vec<CheckResult> {
    let report = design(
        host,
        DesignRequest::Checks(Box::new(CheckOptions {
            base,
            check_ids: ids.to_vec(),
        })),
    );
    assert!(!report.engineering_release);
    match report.outcome {
        Some(DesignOutcome::Checks(o)) => o.checks,
        other => panic!("{other:?} {:#?}", report.issues),
    }
}

pub fn one(host: &ProjectService, base: LinearAnalysisOptions, id: Uuid) -> CheckResult {
    run_checks(host, base, &[id]).remove(0)
}

pub fn find<'a>(r: &'a CheckResult, name: &str) -> &'a Verification {
    r.verifications
        .iter()
        .find(|v| v.name.starts_with(name))
        .unwrap_or_else(|| panic!("{name}: {:#?}", r.verifications))
}

pub fn put_rule(
    host: &ProjectService,
    name: &str,
    kind: &str,
    permanent: f64,
    variable: &[(&str, f64, f64)],
    exceptional: Option<f64>,
) -> Uuid {
    let mut value = json!({"name":name,"kind":kind,"permanent_grouping":"together",
        "permanent":[{"category":"permanent_finish","unfavourable":c(permanent),"favourable":c(permanent)}],
        "variable":variable.iter().map(|(k, lead, psi)| json!({"category":k,"leading":[c(*lead)],"companion":[c(*lead), c(*psi)]})).collect::<Vec<_>>()});
    if let Some(f) = exceptional {
        value["exceptional"] = json!([{"category":"exceptional","factor":c(f)}]);
    }
    put(host, "rule", value)
}

const STOREY: f64 = 4.0;

/// Balanço de dois pavimentos com P e V no topo de cada um, num só pilar.
struct Mast {
    columns: [Uuid; 2],
    nodes: [Uuid; 2],
    wind: Uuid,
    rule: Uuid,
}

fn mast(host: &ProjectService, width: f64, p: f64, h: f64) -> Mast {
    let ids = setup(host, width, width);
    let (c1, base, n1) = member(host, "column", ids, at([0.0; 3]), at([0.0, 0.0, STOREY]));
    let (c2, _, n2) = member(
        host,
        "column",
        ids,
        json!({"point":"node","node_id":n1}),
        at([0.0, 0.0, 2.0 * STOREY]),
    );
    support(host, base, [true; 6]);
    // Carga no fim de cada pilar.
    let load = |f: [f64; 3]| json!([{"member_point":{"member_id":c1,"distance_m":STOREY,"force_n":f}},{"member_point":{"member_id":c2,"distance_m":STOREY,"force_n":f}}]);
    put(
        host,
        "action",
        action(
            "Permanente",
            "permanent_finish",
            "permanent",
            load([0.0, 0.0, -p]),
        ),
    );
    let wind = put(
        host,
        "action",
        action("Vento X", "wind", "variable", load([h, 0.0, 0.0])),
    );
    let rule = put_rule(
        host,
        "última",
        "ultimate_normal",
        1.0,
        &[("wind", 1.0, 0.5)],
        None,
    );
    Mast {
        columns: [c1, c2],
        nodes: [n1, n2],
        wind,
        rule,
    }
}

fn stability(m: &Mast, kind: Value, sway: f64, maximum: f64) -> Value {
    json!({"rule_id":m.rule,"base_elevation_m":0.0,"storeys":[{"name":"P1","node_ids":[m.nodes[0]]},{"name":"P2","node_ids":[m.nodes[1]]}],
        "indicators":[{"name":"momento global","kind":kind,"materials":["concrete"],"minimum_storeys":c(2.0),"allows_transfer":false,"sway_limit":c(sway),"maximum":c(maximum),"amplification_factor":c(0.95)}],
        "horizontal_action_ids":[m.wind],"stiffness_hypothesis":"rigidez bruta do ensaio"})
}

/// u de um balanço com H em z = 4 e 8 m: soma de (z²(3a − z))/6EI.
fn mast_deflection(h: f64, ei: f64) -> [f64; 2] {
    let (a, l) = (STOREY, 2.0 * STOREY);
    let at = |z: f64, a: f64| {
        if z <= a {
            z * z * (3.0 * a - z) / 6.0
        } else {
            a * a * (3.0 * z - a) / 6.0
        }
    };
    [
        h * (at(a, a) + at(a, l)) / ei,
        h * (at(l, a) + at(l, l)) / ei,
    ]
}

#[test]
fn global_stability_matches_hand_values_and_direct_second_order() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (p, h) = (500.0e3, 20.0e3);
    let m = mast(&host, 0.4, p, h);
    let ei = E * 0.4_f64.powi(4) / 12.0;
    let u = mast_deflection(h, ei);
    let m1 = h * 3.0 * STOREY;
    let gamma = 1.0 / (1.0 - p * (u[0] + u[1]) / m1);
    assert!(gamma > 1.1 && gamma < 1.3, "{gamma}");
    let id = check(
        &host,
        "Estabilidade",
        "stability",
        stability(&m, json!({"global_moment":{}}), 1.1, 1.3),
    );
    let r = one(&host, slender(), id);
    let Some(CheckDetail::Stability(d)) = &r.detail else {
        panic!("{r:#?}")
    };
    let row = d
        .rows
        .iter()
        .find(|r| r.direction == "x" && r.first_order_moment_nm.abs() > 1.0)
        .unwrap();
    close(row.first_order_moment_nm, m1, TOL);
    close(row.storeys[0].vertical_n, 2.0 * p, TOL);
    close(row.indicators[0].value.as_ref().unwrap().value, gamma, TOL);
    let v = r
        .verifications
        .iter()
        .find(|v| v.name == "momento global em x" && v.state == CheckState::Satisfies)
        .unwrap();
    assert_eq!(v.combination, row.combination);
    // Governante: pavimento, direção e combinação identificados.
    assert!(v.element == "P1" || v.element == "P2");
    // Combinação majorada inteira: N continua o da combinação, M cresce.
    let base = d
        .amplified_members
        .iter()
        .find(|x| x.member == m.columns[0].to_string())
        .unwrap();
    let g = base
        .maximum
        .iter()
        .chain(&base.minimum)
        .max_by(|a, b| {
            a.concurrent[4]
                .hypot(a.concurrent[5])
                .total_cmp(&b.concurrent[4].hypot(b.concurrent[5]))
        })
        .unwrap();
    close(
        g.concurrent[4].hypot(g.concurrent[5]),
        0.95 * gamma * m1,
        TOL,
    );
    close(g.concurrent[0], -2.0 * p, TOL);
    assert_eq!(g.combination, row.combination);

    // Segunda ordem direta das mesmas combinações: razão de momentos de
    // 1 + ΣP·u₂/M₁, perto do indicador neste caso regular.
    let r = one(&host, second_order(slender()), id);
    let Some(CheckDetail::Stability(d)) = &r.detail else {
        panic!("{r:#?}")
    };
    let row = d
        .rows
        .iter()
        .find(|r| r.direction == "x" && r.direct.is_some())
        .unwrap();
    let direct = row.direct.as_ref().unwrap();
    assert!(
        (direct.amplification / gamma - 1.0).abs() < 0.02,
        "{} {gamma}",
        direct.amplification
    );
    assert!(direct.amplification > 1.1 && direct.drift_ratio > 1.1);

    // Limites de aplicabilidade: acima do máximo nada é extrapolado.
    for (maximum, state) in [
        (gamma * (1.0 + 1e-5), CheckState::Satisfies),
        (gamma * (1.0 - 1e-5), CheckState::OutOfDomain),
    ] {
        basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Estabilidade","kind":{"stability":stability(&m, json!({"global_moment":{}}), 1.1, maximum)}}})).unwrap();
        let r = one(&host, slender(), id);
        assert_eq!(r.state, state);
        if state == CheckState::OutOfDomain {
            let v = r.verifications.iter().find(|v| v.state == state).unwrap();
            assert!(v.demand.is_none() && v.utilisation.is_none());
            let Some(CheckDetail::Stability(d)) = &r.detail else {
                panic!()
            };
            assert!(d.amplified.is_empty());
            // Com a segunda ordem direta o indicador deixa de ser exigido.
            assert_eq!(
                one(&host, second_order(slender()), id)
                    .verifications
                    .iter()
                    .filter(|v| v.state == CheckState::OutOfDomain)
                    .count(),
                0
            );
        }
    }
}

/// Pórtico assimétrico, com pilar que nasce na viga: transição detectada,
/// torção medida e método simplificado bloqueado.
#[test]
fn transfer_and_torsion_are_detected() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let ids = setup(&host, 0.4, 0.4);
    let node = |id: Uuid| json!({"point":"node","node_id":id});
    let (_, a, b) = member(&host, "column", ids, at([0.0; 3]), at([0.0, 0.0, 4.0]));
    let (_, d, e) = member(
        &host,
        "column",
        ids,
        at([8.0, 0.0, 0.0]),
        at([8.0, 0.0, 4.0]),
    );
    let (_, _, m) = member(&host, "beam", ids, node(b), at([3.0, 0.0, 4.0]));
    member(&host, "beam", ids, node(m), node(e));
    let (top, _, t) = member(&host, "column", ids, node(m), at([3.0, 0.0, 8.0]));
    support(&host, a, [true; 6]);
    support(&host, d, [true; 6]);
    put(
        &host,
        "action",
        action(
            "Permanente",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":top,"distance_m":4.0,"force_n":[0.0, 0.0, -200.0e3]}}]),
        ),
    );
    let wind = put(
        &host,
        "action",
        action(
            "Vento Y",
            "wind",
            "variable",
            json!([{"member_point":{"member_id":top,"distance_m":4.0,"force_n":[5.0e3, 20.0e3, 0.0]}}]),
        ),
    );
    let rule = put_rule(
        &host,
        "última",
        "ultimate_normal",
        1.0,
        &[("wind", 1.0, 0.5)],
        None,
    );
    let value = |allows: bool| {
        json!({"rule_id":rule,"base_elevation_m":0.0,"storeys":[{"name":"P1","node_ids":[b, e]},{"name":"P2","node_ids":[t]}],
        "indicators":[{"name":"g","kind":{"global_moment":{}},"materials":["concrete"],"minimum_storeys":c(1.0),"allows_transfer":allows,"sway_limit":c(1.1),"maximum":c(5.0),"amplification_factor":c(1.0)}],
        "horizontal_action_ids":[wind],"stiffness_hypothesis":"rigidez bruta","torsion_ratio":c(1.05)})
    };
    let id = check(&host, "Transição", "stability", value(false));
    let r = one(&host, slender(), id);
    let Some(CheckDetail::Stability(s)) = &r.detail else {
        panic!("{r:#?}")
    };
    assert_eq!(s.transfer_columns, [top.to_string()]);
    assert_eq!(
        r.state,
        CheckState::DoesNotSatisfy,
        "torção acima do limite"
    );
    assert!(
        r.verifications
            .iter()
            .any(|v| v.state == CheckState::OutOfDomain)
    );
    assert!(find(&r, "torção do pavimento em y").demand.unwrap() > 1.05);
    // Equilíbrio do corte: V e P do pavimento 1 são os do topo.
    let row = s
        .rows
        .iter()
        .find(|r| r.direction == "y" && r.first_order_moment_nm.abs() > 1.0)
        .unwrap();
    close(row.storeys[0].shear_n, 20.0e3, TOL);
    close(row.storeys[0].vertical_n, 200.0e3, TOL);
    close(row.first_order_moment_nm, 160.0e3, TOL);
    basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Transição","kind":{"stability":value(true)}}})).unwrap();
    assert!(
        one(&host, slender(), id)
            .verifications
            .iter()
            .all(|v| v.state != CheckState::OutOfDomain)
    );
}

pub fn concrete_input(fck: f64) -> Value {
    json!({"name":"C30","code":{"norm":"Norma fictícia","edition":"ensaio","amendments":"nenhuma","verified_by":"teste"},
        "concrete":{"name":"C30","fck_pa":fck,"fck_origin":origin(),"minimum_fck_pa":c(20.0e6),"maximum_fck_pa":c(50.0e6),"mean_increment_pa":c(8.0e6),"partial_factor":c(1.5),"long_term_factor":c(0.8),
            "age_factor":c(1.0),"age_days":28.0,"peak_strain":c(0.002),"ultimate_strain":c(0.0035),"exponent":c(2.0),"service_modulus_pa":c(E),"tensile_strength_pa":c(3.0e6)},
        "steel":{"name":"Aço","fyk_pa":500.0e6,"fyk_origin":origin(),"partial_factor":c(1.25),"modulus_pa":c(200.0e9),"ultimate_strain":c(0.01)},
        "durability":{"environment_class":"II fictícia","class_origin":origin(),"design_life_years":50.0,"nominal_cover_m":c(0.02),"minimum_fck_pa":c(25.0e6),"maximum_water_cement":c(0.6),"specified_water_cement":0.5}})
}

fn rebar(y: f64, z: f64, d: f64) -> Value {
    json!({"y_m":y,"z_m":z,"diameter_m":d})
}
fn outline(b: f64, h: f64) -> Value {
    json!([[0.0, 0.0], [b, 0.0], [b, h], [0.0, h]])
}

/// Viga fissurada com carga mantida, etapas e vedação, refeita à mão com
/// Branson, 5qL⁴/384EI e a lei de fluência escrita aqui.
#[test]
fn cracked_deflection_in_stages_matches_the_hand_history() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, false);
    let on = |q: f64| json!([line(b.members[0], q), line(b.members[1], q)]);
    let own = put(
        &host,
        "action",
        action("Estrutura", "permanent_finish", "permanent", on(-6.0e3)),
    );
    let wall = put(
        &host,
        "action",
        action("Vedação", "partition", "permanent", on(-4.0e3)),
    );
    let live = put(
        &host,
        "action",
        action("Uso", "occupancy", "variable", on(-5.0e3)),
    );
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let law = put(
        &host,
        "law",
        json!({"id":"lei","modulus":[[0.0, E]],"origin":origin(),
        "creep":{"reference_modulus_pa":E,"final_coefficient":2.0,"age_factor":[[0.0, 1.0]],"development":{"hyperbolic":{"half_time_days":100.0,"exponent":1.0}}},
        "shrinkage":{"final_strain":-3.0e-4,"start_age_days":0.0,"development":{"hyperbolic":{"half_time_days":100.0,"exponent":1.0}}}}),
    );
    let load = |id: Uuid, f: f64, s: bool| json!({"action_id":id,"factor":c(f),"sustained":s});
    let ratio = |v: f64| json!({"span_ratio":c(v)});
    let limit = |purpose: &str, kind: &str, mut v: Value| {
        v["purpose"] = json!(purpose);
        v["kind"] = json!(kind);
        if kind == "incremental" {
            v["after_step"] = json!("vedação");
        }
        v
    };
    let value = json!({"member_ids":b.members,"support":"both_ends","combination_kind":"service_quasi_permanent",
        "steps":[{"name":"escoras","time_days":28.0,"loads":[load(own, 1.0, true)]},{"name":"vedação","time_days":100.0,"loads":[load(wall, 1.0, true)]},{"name":"uso","time_days":200.0,"loads":[load(live, 0.4, true), load(live, 0.6, false)]}],
        "end_time_days":10_000.0,
        "cracked":{"concrete_id":concrete,"section":{"outline_m":outline(0.2, 0.5),"bars":[rebar(0.05, 0.05, 0.025), rebar(0.15, 0.05, 0.025)]},"inertia_exponent":c(3.0),"by_section":false},
        "deferred":{"law_id":law,"casting_day":0.0,"creep_factor":c(0.7),"shrinkage_curvature":c(1.5)},
        "camber_m":0.01,
        "limits":[limit("aparência", "total_less_camber", ratio(250.0)), limit("total", "total", ratio(100.0)), limit("fissuras na vedação", "incremental", json!({"span_ratio":c(500.0),"absolute_m":c(0.01)})), limit("uso", "variable", ratio(350.0))]});
    let id = check(&host, "Flecha", "deflection", value.clone());
    let r = one(&host, slender(), id);
    let Some(CheckDetail::Deflection(d)) = &r.detail else {
        panic!("{r:#?}")
    };
    // Referência independente.
    let as_ = 2.0 * PI * 0.0125 * 0.0125;
    let na = as_ * 200.0e9 / E;
    let x = (-na + (na * na + 2.0 * 0.2 * na * 0.45).sqrt()) / 0.2;
    let cracked = 0.2 * x.powi(3) / 3.0 + na * (0.45 - x).powi(2);
    let mr = 3.0e6 * 0.2 * 0.25 / 6.0;
    let inertia = |q: f64| {
        let k = (mr / (q * SPAN * SPAN / 8.0)).powi(3).min(1.0);
        k * INERTIA + (1.0 - k) * cracked
    };
    let w = |q: f64, i: f64| 5.0 * q * SPAN.powi(4) / (384.0 * E * i);
    let g = |t: f64| t / (100.0 + t);
    let q = [6.0e3, 10.0e3, 15.0e3];
    let kept = [6.0e3, 10.0e3, 12.0e3];
    let i: Vec<f64> = q.iter().map(|q| inertia(*q)).collect();
    let sustained: Vec<f64> = (0..3).map(|k| w(kept[k], i[k])).collect();
    let times = [28.0, 100.0, 200.0];
    let creep = |k: usize, t: f64| {
        (0..=k)
            .map(|j| {
                (sustained[j] - if j > 0 { sustained[j - 1] } else { 0.0 })
                    * 0.7
                    * 2.0
                    * g(t - times[j])
            })
            .sum::<f64>()
    };
    let shrink = |t: f64| 1.5 * 3.0e-4 * (g(t) - g(28.0)) * SPAN * SPAN / 8.0;
    let tolerance = 2.0e-4;
    close(d.section.unwrap().cracked_m4, cracked, 1e-6);
    for k in 0..3 {
        close(d.history[k].instantaneous_m, w(q[k], i[k]), tolerance);
        close(
            d.history[k].total_m,
            w(q[k], i[k]) + creep(k, times[k]) + shrink(times[k]),
            tolerance,
        );
    }
    let end = w(q[2], i[2]) + creep(2, 1.0e4) + shrink(1.0e4);
    let after = w(q[1], i[1]) + creep(1, 100.0) + shrink(100.0);
    close(d.history[3].creep_m, creep(2, 1.0e4), tolerance);
    close(
        find(&r, "flecha total: total").demand.unwrap(),
        end,
        tolerance,
    );
    close(
        find(&r, "flecha total menos a contraflecha")
            .demand
            .unwrap(),
        end - 0.01,
        tolerance,
    );
    let v = find(&r, "flecha incremental");
    close(v.demand.unwrap(), end - after, 5.0 * tolerance);
    close(v.limit.unwrap(), 0.01, 1e-12);
    assert_eq!(v.reference.as_ref().unwrap().item, "tabela do teste");
    close(
        find(&r, "flecha das cargas não mantidas").demand.unwrap(),
        w(3.0e3, i[2]),
        tolerance,
    );
    // A contraflecha só muda a aparência.
    let mut flat = value;
    flat["camber_m"] = json!(0.0);
    basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Flecha","kind":{"deflection":flat}}})).unwrap();
    let other = one(&host, slender(), id);
    let Some(CheckDetail::Deflection(o)) = &other.detail else {
        panic!()
    };
    assert_eq!(o.history, d.history);
}

#[test]
fn known_settlement_and_uncracked_concrete_are_reported() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, false);
    let on = |q: f64| json!([line(b.members[0], q), line(b.members[1], q)]);
    let own = put(
        &host,
        "action",
        action("Estrutura", "permanent_finish", "permanent", on(-6.0e3)),
    );
    let mut settle = action(
        "Recalque",
        "settlement",
        "permanent",
        json!([{"settlement":{"support_id":b.supports[1],"dof":"uz","value":-0.012}}]),
    );
    settle["duration"] = json!("permanent");
    let settle = put(&host, "action", settle);
    let load = |id: Uuid| json!({"action_id":id,"factor":c(1.0),"sustained":true});
    let id = check(
        &host,
        "Recalque",
        "deflection",
        json!({"member_ids":b.members,"support":"both_ends","combination_kind":"service_rare","steps":[{"name":"única","time_days":0.0,"loads":[load(own), load(settle)]}],"end_time_days":1.0,
        "limits":[{"purpose":"distorção","kind":"differential","absolute_m":c(0.0119)},{"purpose":"total","kind":"total","span_ratio":c(250.0)}]}),
    );
    let r = one(&host, slender(), id);
    let v = find(&r, "deslocamento diferencial dos apoios");
    close(v.demand.unwrap(), 0.012, TOL);
    assert_eq!(v.state, CheckState::DoesNotSatisfy);
    // A flecha é medida da corda: o recalque não entra nela.
    close(
        find(&r, "flecha total").demand.unwrap(),
        5.0 * 6.0e3 * SPAN.powi(4) / (384.0 * E * INERTIA),
        2.0e-4,
    );
    // Concreto sem armadura informada: a fissuração fica pendente.
    assert_eq!(find(&r, "fissuração").state, CheckState::IncompleteData);
}

/// Piso representado pela viga com massa no meio: um grau de liberdade.
#[test]
fn floor_vibration_matches_the_oscillator_at_the_limits() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, false);
    put(
        &host,
        "action",
        action(
            "Permanente",
            "permanent_finish",
            "permanent",
            json!([line(b.members[0], -1.0)]),
        ),
    );
    let mass = 3000.0;
    let base: LinearAnalysisOptions = serde_json::from_value(json!({"formulation_justification":"Referência.","modal":{"modes":2,"mass_matrix":"lumped","segments_per_member":1,"material_density":false,
        "nodal_masses":[{"node_id":b.middle,"translational_kg":[mass, 0.0, mass],"origin":origin()}],"participation":{"directions":["x", "z"],"minimum_ratio":0.9,"origin":origin()}}})).unwrap();
    let f = (48.0 * E * INERTIA / SPAN.powi(3) / mass).sqrt() / (2.0 * PI);
    let (force, xi) = (250.0, 0.02);
    let value = |order: u32, range: [f64; 2], xi: f64, limit: f64| {
        json!({"use_description":"caminhar","excited_node_id":b.middle,"measured_node_id":b.middle,"direction":[0.0, 0.0, 1.0],
        "harmonics":[{"order":order,"amplitude_n":force,"origin":origin()}],"frequency_range_hz":range,"damping_ratio":c(xi),"maximum_acceleration_m_per_s2":c(limit),"minimum_frequency_hz":c(f * 0.999),"resonance_separation":c(0.2)})
    };
    let exact = |r: f64, xi: f64| {
        force / mass * r * r / ((1.0 - r * r).powi(2) + (2.0 * xi * r).powi(2)).sqrt()
    };
    // Metade da frequência: imediatamente acima e abaixo do limite.
    let a = exact(0.5, xi);
    for (limit, state) in [
        (a * (1.0 + 1e-6), CheckState::Satisfies),
        (a * (1.0 - 1e-6), CheckState::DoesNotSatisfy),
    ] {
        let id = check(
            &host,
            &format!("Piso {limit}"),
            "vibration",
            value(1, [0.5 * f, 0.5 * f], xi, limit),
        );
        let r = one(&host, base.clone(), id);
        close(find(&r, "aceleração").demand.unwrap(), a, 1e-7);
        assert_eq!(r.state, state, "{:#?}", r.verifications);
        assert_eq!(
            find(&r, "afastamento da ressonância").state,
            CheckState::Satisfies
        );
    }
    // O segundo harmônico ressoa: impedimento claro e resposta ∝ 1/ξ.
    let mut peaks = Vec::new();
    for xi in [0.02, 0.01] {
        let id = check(
            &host,
            &format!("Ressonância {xi}"),
            "vibration",
            value(2, [0.45 * f, 0.55 * f], xi, 100.0),
        );
        let r = one(&host, base.clone(), id);
        assert_eq!(
            find(&r, "afastamento da ressonância").state,
            CheckState::DoesNotSatisfy
        );
        peaks.push(find(&r, "aceleração").demand.unwrap());
        assert!(peaks[peaks.len() - 1] >= force / (2.0 * xi * mass) * (1.0 - 1e-6));
    }
    assert!((peaks[1] / peaks[0] - 2.0).abs() < 0.01);
    // Sem modos, ou com modos insuficientes, não há aceleração inventada.
    let id = check(
        &host,
        "Sem modos",
        "vibration",
        value(1, [20.0 * f, 20.0 * f], xi, 100.0),
    );
    for b in [slender(), base] {
        let r = one(&host, b, id);
        assert!(r.state == CheckState::IncompleteData && r.detail.is_none());
    }
}

#[test]
fn fatigue_uses_the_forces_of_each_moment_and_refuses_another_material() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, false);
    let on = |q: f64| json!([line(b.members[0], q), line(b.members[1], q)]);
    put(
        &host,
        "action",
        action("Permanente", "permanent_finish", "permanent", on(-2.0e3)),
    );
    let own = design_basis_first(&host);
    let live = put(
        &host,
        "action",
        action("Uso", "occupancy", "variable", on(-5.0e3)),
    );
    let pull = put(
        &host,
        "action",
        action(
            "Tração",
            "variable_equipment",
            "variable",
            json!([{"member_point":{"member_id":b.members[1],"distance_m":SPAN / 2.0,"force_n":[80.0e3, 0.0, 0.0]}}]),
        ),
    );
    let state = |name: &str, f: [f64; 2]| json!({"name":name,"actions":[{"action_id":own,"factor":1.0},{"action_id":live,"factor":f[0]},{"action_id":pull,"factor":f[1]}]});
    let value = |material: &str| {
        json!({"member_id":b.members[0],"position_m":SPAN / 2.0,"point_m":[0.0, -0.25],
        "detail":{"category":"fictícia","material":material,"reference_range_pa":c(5.0e6),"reference_cycles":c(1.0e6),"slope":c(3.0),"load_factor":c(1.0),"resistance_factor":c(1.0),"damage_limit":c(1.0)},
        "history":[state("vazia", [0.0, 0.0]), state("uso", [1.0, 0.0]), state("tração", [0.0, 1.0]), state("juntas", [1.0, 1.0])],"repetitions":1.0e5,"history_origin":origin()})
    };
    let id = check(&host, "Fadiga", "fatigue", value("concrete"));
    let r = one(&host, slender(), id);
    let Some(CheckDetail::Fatigue(d)) = &r.detail else {
        panic!("{r:#?}")
    };
    let bend = |q: f64| q * SPAN * SPAN / 8.0 * 0.25 / INERTIA;
    let (m, n) = (bend(5.0e3), 80.0e3 / 0.1);
    close(d.history[1].stress_pa, bend(7.0e3), TOL);
    close(d.history[3].stress_pa, bend(7.0e3) + n, TOL);
    // vazia → uso → tração → juntas: um ciclo de m + n e um de m − n.
    assert_eq!(d.cycles.len(), 2);
    close(d.cycles[0].range_pa, m + n, TOL);
    close(d.cycles[1].range_pa, m - n, TOL);
    let damage = 1.0e5 / 1.0e6 * (((m + n) / 5.0e6).powi(3) + ((m - n) / 5.0e6).powi(3));
    close(d.damage, damage, 1e-5);
    basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Fadiga","kind":{"fatigue":value("steel")}}})).unwrap();
    let r = one(&host, slender(), id);
    assert!(r.state == CheckState::OutOfDomain && r.detail.is_none());
    assert!(
        r.verifications[0]
            .note
            .as_ref()
            .unwrap()
            .contains("não vale para outro")
    );
}

fn design_basis_first(host: &ProjectService) -> Uuid {
    host.design_basis().unwrap().basis.actions[0].id
}

/// Barra livre e impedida, gradiente e combinação excepcional contra normal.
#[test]
fn fire_separates_action_analysis_and_resistance() {
    for fixed in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let host = service(&directory);
        let ids = setup(&host, 0.2, 0.5);
        let (m, a, b) = member(&host, "beam", ids, at([0.0; 3]), at([5.0, 0.0, 0.0]));
        support(&host, a, [true; 6]);
        if fixed {
            support(&host, b, [true; 6]);
        }
        put(
            &host,
            "action",
            action(
                "Permanente",
                "permanent_finish",
                "permanent",
                json!([{"member_line":{"member_id":m,"start_m":0.0,"end_m":5.0,"start_n_per_m":[0.0, 0.0, -4.0e3],"end_n_per_m":[0.0, 0.0, -4.0e3]}}]),
            ),
        );
        let table = |v: f64| json!({"points":[[-50.0, v], [2000.0, v]],"origin":origin()});
        let face = json!({"curve":{"table":{"points":[[0.0, 500.0], [300.0, 500.0]],"origin":origin()}},"convection":c(25.0),"emissivity":c(0.7)});
        let normal = put_rule(&host, "normal", "ultimate_normal", 1.4, &[], None);
        let rule = put_rule(
            &host,
            "incêndio",
            "ultimate_exceptional",
            1.0,
            &[],
            Some(1.0),
        );
        let value = |time: Option<f64>| {
            let mut v = json!({"member_ids":[m],"classification":{"occupancy":"escritório fictício","building_height_m":12.0,"floor_area_m2":900.0,"origin":origin()},"axis":"z","thermal_expansion_per_k":c(1.0e-5),
                "slab":{"depth_m":0.5,"initial_c":20.0,"conductivity":table(1.5),"volumetric_heat":table(2.2e6),"negative_face":face},"rule_id":rule,"normal_rule_id":normal,
                "hot_properties":[{"material":"concrete","name":"resistência retida","retained":{"points":[[20.0, 1.0], [100.0, 0.7]],"origin":origin()},"reference":c(1.0)["reference"]}]});
            if let Some(t) = time {
                v["required_time_min"] = c(t);
            }
            v
        };
        let id = check(&host, "Incêndio", "fire", value(None));
        // Sem o tempo requerido nada é deduzido da ocupação.
        let r = one(&host, slender(), id);
        assert!(r.state == CheckState::IncompleteData && r.detail.is_none());
        assert!(
            r.verifications[0]
                .note
                .as_ref()
                .unwrap()
                .contains("tempo requerido")
        );
        basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Incêndio","kind":{"fire":value(Some(60.0))}}})).unwrap();
        put(
            &host,
            "action",
            action(
                "Fogo",
                "exceptional",
                "exceptional",
                json!([{"fire":{"check_id":id}}]),
            ),
        );
        let r = one(&host, slender(), id);
        let Some(CheckDetail::Fire(d)) = &r.detail else {
            panic!("{r:#?}")
        };
        assert_eq!(
            (r.state, d.profile.time_min),
            (CheckState::NotCalculated, 60.0)
        );
        assert_eq!(
            find(&r, "resistência a quente").state,
            CheckState::NotCalculated
        );
        // Face de baixo quente: mais quente em −z.
        assert!(
            d.profile.uniform_k > 5.0 && d.profile.gradient_k_per_m < -10.0,
            "{:?}",
            d.profile
        );
        let only = &d.thermal_only[0];
        let (n, my) = if fixed {
            (
                -E * 0.1 * 1.0e-5 * d.profile.uniform_k,
                -E * INERTIA * 1.0e-5 * d.profile.gradient_k_per_m,
            )
        } else {
            (0.0, 0.0)
        };
        for g in [&only.maximum[0], &only.minimum[0]] {
            assert!(
                (g.value - n).abs() < 1e-6 * E * 0.1 * 1.0e-5 * d.profile.uniform_k,
                "{} {n}",
                g.value
            );
            assert!(
                (g.concurrent[4] - my).abs() < 1.0,
                "{} {my}",
                g.concurrent[4]
            );
        }
        // Normal: só a permanente, com 1,4. Excepcional: 1,0 e a temperatura.
        let q = if fixed {
            4.0e3 * 25.0 / 12.0
        } else {
            4.0e3 * 25.0 / 2.0
        };
        close(d.normal[0].maximum[4].value, 1.4 * q, TOL);
        close(d.exceptional[0].maximum[4].value, q + my, 1e-5);
        assert!(
            d.hot_properties[0].at_maximum.is_none() && d.hot_properties[0].at_mean.is_some(),
            "a tabela não é extrapolada"
        );
        let v = one(&host, slender(), id);
        assert_eq!(v.rules.len(), 2);
    }
}

/// Dois vãos que perdem o apoio central, e o lado que vira mecanismo.
#[test]
fn support_loss_uses_the_exceptional_rule_and_reports_mechanisms() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, true);
    let q = 3.0e3;
    put(
        &host,
        "action",
        action(
            "Permanente",
            "permanent_finish",
            "permanent",
            json!([line(b.members[0], -q), line(b.members[1], -q)]),
        ),
    );
    put(
        &host,
        "action",
        action(
            "Explosão",
            "exceptional",
            "exceptional",
            json!([{"member_point":{"member_id":b.members[0],"distance_m":1.0,"force_n":[1.0, 0.0, 0.0]}}]),
        ),
    );
    let normal = put_rule(&host, "normal", "ultimate_normal", 1.0, &[], None);
    let rule = put_rule(
        &host,
        "excepcional",
        "ultimate_exceptional",
        1.0,
        &[],
        Some(1.0),
    );
    let value = |rule: Uuid, lost: Uuid, limit: f64| json!({"rule_id":rule,"removed_member_ids":[],"removed_support_ids":[lost],"method":c(1.0)["reference"],"maximum_displacement_m":c(limit)});
    let w = 5.0 * q * SPAN.powi(4) / (384.0 * E * INERTIA);
    let id = check(
        &host,
        "Central",
        "support_loss",
        value(rule, b.supports[2], w * 1.001),
    );
    let r = one(&host, slender(), id);
    close(
        find(&r, "deslocamento após a perda").demand.unwrap(),
        w,
        1e-5,
    );
    let Some(CheckDetail::SupportLoss(d)) = &r.detail else {
        panic!("{r:#?}")
    };
    let m = d
        .members
        .iter()
        .find(|m| m.member == b.members[0].to_string())
        .unwrap();
    close(m.minimum[4].value, -q * SPAN * SPAN / 8.0, TOL);
    assert_eq!(
        r.state,
        CheckState::NotCalculated,
        "a resistência fica pendente"
    );
    let tight = check(
        &host,
        "Central apertado",
        "support_loss",
        value(rule, b.supports[2], w * 0.999),
    );
    assert_eq!(
        one(&host, slender(), tight).state,
        CheckState::DoesNotSatisfy
    );
    // Perder os dois apoios do vão 2 deixa um mecanismo.
    let mut both = value(rule, b.supports[1], 1.0);
    both["removed_support_ids"] = json!([b.supports[1], b.supports[2]]);
    let id = check(&host, "Mecanismo", "support_loss", both);
    let r = one(&host, slender(), id);
    assert_eq!(
        find(&r, "equilíbrio após a perda").state,
        CheckState::DoesNotSatisfy
    );
    // Regra de uso normal não serve para situação excepcional.
    let id = check(
        &host,
        "Regra errada",
        "support_loss",
        value(normal, b.supports[2], 1.0),
    );
    assert_eq!(one(&host, slender(), id).state, CheckState::OutOfDomain);
}

const FACE: f64 = 0.05;

/// Materiais, durabilidade e seção isolada com esforços externos.
#[test]
fn materials_stay_in_their_domain_and_isolated_sections_limit_the_conclusion() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let put_concrete = |v: Value| {
        basis(
            &host,
            json!({"operation":"put_concrete","id":Uuid::new_v4(),"concrete":v}),
        )
    };
    let message = |v: Value| put_concrete(v).unwrap_err().to_string();
    assert!(message(concrete_input(50.1e6)).contains("concrete_out_of_domain"));
    assert!(message(concrete_input(19.9e6)).contains("concrete_out_of_domain"));
    assert!(message(concrete_input(24.9e6)).contains("durability_strength"));
    let mut other = concrete_input(30.0e6);
    other["concrete"]["partial_factor"]["reference"]["edition"] = json!("anterior");
    assert!(message(other).contains("vinculado à edição"));
    let id = put(&host, "concrete", concrete_input(50.0e6));
    basis(
        &host,
        json!({"operation":"put_concrete","id":id,"concrete":concrete_input(30.0e6)}),
    )
    .unwrap();
    // Compressão centrada: 0,09·16 MPa + As·(400 − 16) MPa.
    let bars = json!([
        rebar(FACE, FACE, 0.02),
        rebar(0.3 - FACE, FACE, 0.02),
        rebar(0.3 - FACE, 0.3 - FACE, 0.02),
        rebar(FACE, 0.3 - FACE, 0.02)
    ]);
    let n = 0.09 * 16.0e6 + 4.0 * PI * 1.0e-4 * 384.0e6;
    let demand = |name: &str, n: f64, my: f64, mz: f64| json!({"combination":name,"forces":{"n":n,"my":my,"mz":mz},"provenance":origin()});
    let value = |bars: Value| json!({"concrete_id":id,"section":{"outline_m":outline(0.3, 0.3),"bars":bars},"stirrup_diameter_m":0.005,"demands":[demand("A", -0.8 * n, 0.0, 0.0), demand("B", -400.0e3, 40.0e3, 30.0e3)]});
    let section = check(&host, "Seção", "concrete_section", value(bars.clone()));
    let r = one(&host, Default::default(), section);
    let Some(CheckDetail::Concrete(d)) = &r.detail else {
        panic!("{r:#?}")
    };
    close(d.sections[0].capacity.utilisation, 0.8, 1e-7);
    let s = d.basis.strengths;
    assert_eq!(
        (s.characteristic_pa, s.mean_pa, s.design_pa, s.diagram_pa),
        (30.0e6, 38.0e6, 20.0e6, 16.0e6)
    );
    assert_eq!(
        (
            d.basis.durability.environment_class.as_str(),
            d.basis.code.edition.as_str()
        ),
        ("II fictícia", "ensaio")
    );
    close(find(&r, "cobrimento").demand.unwrap(), 0.035, 1e-9);
    assert!(
        r.hypotheses
            .iter()
            .any(|h| h.contains("não foi modelada nem aprovada"))
    );
    let oblique = d.sections[1].capacity.clone();
    assert!(
        oblique.resistance.my / oblique.resistance.mz > 1.333
            && oblique.resistance.my / oblique.resistance.mz < 1.334
    );
    // Retirar ou mover barra muda a capacidade e torna o anterior obsoleto.
    assert!(
        host.last_design(DesignKind::Checks)
            .unwrap()
            .unwrap()
            .current
    );
    for change in [
        json!([bars[0], bars[1], bars[2]]),
        json!([bars[0], bars[1], bars[2], rebar(0.12, 0.12, 0.02)]),
    ] {
        basis(&host, json!({"operation":"put_check","id":section,"check":{"name":"Seção","kind":{"concrete_section":value(change)}}})).unwrap();
        assert!(
            !host
                .last_design(DesignKind::Checks)
                .unwrap()
                .unwrap()
                .current
        );
        let r = one(&host, Default::default(), section);
        let Some(CheckDetail::Concrete(d)) = &r.detail else {
            panic!()
        };
        assert!((d.sections[1].capacity.utilisation / oblique.utilisation - 1.0).abs() > 0.02);
    }
    let failing = json!({"operation":"remove","id":id});
    assert!(
        basis(&host, failing).is_err(),
        "concreto em uso não sai do cadastro"
    );
}

fn beam_check(concrete: Uuid, rule: Uuid, stretches: Value) -> Value {
    json!({"concrete_id":concrete,"rule_id":rule,"outline_m":outline(0.2, 0.5),"web_width_m":0.2,"stretches":stretches,
        "minimum_steel_ratio":c(0.0015),"maximum_steel_ratio":c(0.04),"maximum_neutral_axis":c(0.45),"minimum_span_depth":c(2.0),
        "shear":{"strut_factor":c(0.25),"concrete_factor":c(0.6),"tensile_strength_pa":c(1.4e6),"strut_angle_deg":c(45.0),"lever_arm_ratio":c(0.9),"maximum_stirrup_stress_pa":c(400.0e6),"minimum_ratio":c(0.001),
            "spacing_low":[c(0.6), c(0.3)],"spacing_high":[c(0.3), c(0.2)],"spacing_change":c(0.67)}})
}
fn stretch(name: &str, member: Uuid, bottom: f64, top: f64) -> Value {
    json!({"name":name,"member_id":member,"start_m":0.0,"end_m":SPAN / 2.0,"stirrups":{"diameter_m":0.008,"legs":2,"spacing_m":0.15},
        "bars":[rebar(FACE, FACE, bottom), rebar(0.2 - FACE, FACE, bottom), rebar(FACE, 0.5 - FACE, top), rebar(0.2 - FACE, 0.5 - FACE, top)]})
}

/// Momento resistente à mão com armadura simples e dupla: equilíbrio com
/// bissecção escrita aqui, parábola-retângulo integrada em forma fechada.
pub fn hand_moment(b: f64, d: f64, dc: f64, bottom: f64, top: f64) -> f64 {
    let fc = 16.0e6;
    let steel = |e: f64| (200.0e9 * e).clamp(-400.0e6, 400.0e6);
    let (mut lo, mut hi) = (1.0e-4, d);
    let mut m = 0.0;
    for _ in 0..200 {
        let x = (lo + hi) / 2.0;
        // Domínio 3 (borda em 3,5‰) ou 2 (aço em 10‰).
        let edge = (0.01 * x / (d - x)).min(0.0035);
        let u = edge / 0.002;
        let (k1, first) = if u <= 1.0 {
            (u - u * u / 3.0, u * (2.0 / 3.0 - u / 4.0))
        } else {
            (1.0 - 1.0 / (3.0 * u), 0.5 - 1.0 / (12.0 * u * u))
        };
        let concrete = b * x * fc * k1;
        let (es, ec) = (edge * (d - x) / x, edge * (x - dc) / x);
        let displaced = if ec <= 0.0 {
            0.0
        } else if ec >= 0.002 {
            fc
        } else {
            fc * (ec / 0.002) * (2.0 - ec / 0.002)
        };
        let (t, c) = (bottom * steel(es), top * (steel(ec) - displaced));
        if t > concrete + c {
            lo = x
        } else {
            hi = x
        }
        m = concrete * (d - x + x * first / k1) + c * (d - dc);
    }
    m
}

/// Biapoiada: três seções à mão, trecho a trecho, cortante e escolha.
#[test]
fn beam_bending_shear_and_choice_match_manual_sections() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, false);
    let on = |q: f64| json!([line(b.members[0], q), line(b.members[1], q)]);
    put(
        &host,
        "action",
        action("Permanente", "permanent_finish", "permanent", on(-8.0e3)),
    );
    put(
        &host,
        "action",
        action("Uso", "occupancy", "variable", on(-4.0e3)),
    );
    let rule = put_rule(
        &host,
        "última",
        "ultimate_normal",
        1.4,
        &[("occupancy", 1.4, 0.5)],
        None,
    );
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let q = 1.4 * 12.0e3;
    let m = q * SPAN * SPAN / 8.0;
    let mut id = None;
    for (bottom, top) in [(0.02, 0.008), (0.025, 0.01), (0.032, 0.025)] {
        let mut value = beam_check(
            concrete,
            rule,
            json!([
                stretch("T1", b.members[0], bottom, top),
                stretch("T2", b.members[1], bottom, top)
            ]),
        );
        value["choice"] =
            json!({"diameters_m":[0.016, 0.02, 0.025],"maximum_count":8,"clear_spacing_m":c(0.02)});
        let command = json!({"name":"Viga","kind":{"concrete_beam":value}});
        let own = *id.get_or_insert_with(Uuid::new_v4);
        basis(
            &host,
            json!({"operation":"put_check","id":own,"check":command}),
        )
        .unwrap();
        let r = one(&host, slender(), own);
        let Some(CheckDetail::Concrete(d)) = &r.detail else {
            panic!("{r:#?}")
        };
        let area = |d: f64| PI * d * d / 2.0;
        let resistance = hand_moment(0.2, 0.45, 0.05, area(bottom), area(top));
        for t in ["T1", "T2"] {
            let v = r
                .verifications
                .iter()
                .find(|v| v.name == "flexão com força normal" && v.element == t)
                .unwrap();
            close(v.demand.unwrap(), m, 1e-6);
            close(v.limit.unwrap(), resistance, 1e-5);
            assert_eq!(v.state == CheckState::Satisfies, m <= resistance);
            assert_eq!(
                r.rules[0].expressions[r.rules[0]
                    .combinations
                    .iter()
                    .position(|c| c.id == v.combination)
                    .unwrap()],
                "1.4·Permanente + 1.4·Uso"
            );
        }
        close(
            find(&r, "ductilidade").demand.unwrap(),
            d.sections[0].capacity.neutral_axis_ratio.unwrap(),
            1e-9,
        );
        let shear = d.shear.iter().map(|s| s.shear_n.abs()).fold(0.0, f64::max);
        close(shear, q * SPAN / 2.0, 1e-6);
        close(
            find(&r, "biela comprimida, cortante").utilisation.unwrap(),
            shear / (0.25 * 20.0e6 * 0.2 * 0.45),
            1e-6,
        );
        // Alternativas: a mais leve de cada bitola atende com a altura real.
        for a in d.alternatives.iter().filter(|a| a.satisfies) {
            assert!(a.utilisation <= 1.0 && a.effective_depth_m < 0.5 - 0.028);
            assert!(!d.alternatives.iter().any(|o| o.stretch == a.stretch
                && o.diameter_m == a.diameter_m
                && o.count < a.count
                && o.satisfies));
        }
        let light: Vec<_> = d.alternatives.iter().filter(|a| a.lightest).collect();
        assert_eq!(light.len(), 2);
        assert!(light.iter().all(|l| {
            d.alternatives
                .iter()
                .filter(|a| a.satisfies && a.stretch == l.stretch)
                .all(|a| a.area_m2 >= l.area_m2)
        }));
        // Duas camadas têm menor altura útil que uma da mesma bitola.
        if let Some(two) = d.alternatives.iter().find(|a| a.layers == 2) {
            let one = d
                .alternatives
                .iter()
                .find(|a| a.layers == 1 && a.diameter_m == two.diameter_m)
                .unwrap();
            assert!(two.effective_depth_m < one.effective_depth_m);
        }
    }
    // Armadura mínima e ductilidade, imediatamente dos dois lados.
    let own = id.unwrap();
    let ratio = PI * 0.02 * 0.02 / 2.0 / 0.1;
    for (minimum, state) in [
        (ratio * 0.9999, CheckState::Satisfies),
        (ratio * 1.0001, CheckState::DoesNotSatisfy),
    ] {
        let mut value = beam_check(
            concrete,
            rule,
            json!([stretch("T1", b.members[0], 0.02, 0.008)]),
        );
        value["minimum_steel_ratio"] = c(minimum);
        basis(&host, json!({"operation":"put_check","id":own,"check":{"name":"Viga","kind":{"concrete_beam":value}}})).unwrap();
        assert_eq!(
            find(&one(&host, slender(), own), "armadura mínima").state,
            state
        );
    }
    let reached = {
        let r = one(&host, slender(), own);
        find(&r, "ductilidade").demand.unwrap()
    };
    for (limit, state) in [
        (reached * 1.0001, CheckState::Satisfies),
        (reached * 0.9999, CheckState::DoesNotSatisfy),
    ] {
        let mut value = beam_check(
            concrete,
            rule,
            json!([stretch("T1", b.members[0], 0.02, 0.008)]),
        );
        value["maximum_neutral_axis"] = c(limit);
        basis(&host, json!({"operation":"put_check","id":own,"check":{"name":"Viga","kind":{"concrete_beam":value}}})).unwrap();
        assert_eq!(
            find(&one(&host, slender(), own), "ductilidade").state,
            state
        );
    }
    // Abertura sem limites, dentro e fora deles.
    let opening = json!([{"member_id":b.members[0],"centre_m":2.0,"width_m":0.2,"height_m":0.1}]);
    for (limits, blocked) in [(None, true), (Some(0.25), false), (Some(0.19), true)] {
        let mut value = beam_check(
            concrete,
            rule,
            json!([stretch("T1", b.members[0], 0.02, 0.008)]),
        );
        value["openings"] = opening.clone();
        if let Some(l) = limits {
            value["opening_limits"] =
                json!({"height_ratio":c(l),"width_ratio":c(1.0),"support_distance_ratio":c(1.0)});
        }
        basis(&host, json!({"operation":"put_check","id":own,"check":{"name":"Viga","kind":{"concrete_beam":value}}})).unwrap();
        let r = one(&host, slender(), own);
        assert_eq!(
            r.verifications
                .iter()
                .any(|v| v.name == "região de abertura" && v.state == CheckState::OutOfDomain),
            blocked
        );
    }
}

/// Contínua de dois vãos com redistribuição, e balanço.
#[test]
fn continuous_beam_redistribution_needs_its_requirements() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, true);
    let l = SPAN / 2.0;
    let q = 30.0e3;
    put(
        &host,
        "action",
        action(
            "Permanente",
            "permanent_finish",
            "permanent",
            json!([line(b.members[0], -q), line(b.members[1], -q)]),
        ),
    );
    let rule = put_rule(&host, "última", "ultimate_normal", 1.0, &[], None);
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let value = |factor: f64, a: f64| {
        let mut v = beam_check(
            concrete,
            rule,
            json!([
                stretch("T1", b.members[0], 0.02, 0.02),
                stretch("T2", b.members[1], 0.02, 0.02)
            ]),
        );
        v["redistribution"] = json!([{"node_id":b.middle,"factor":factor}]);
        v["redistribution_limits"] = json!({"ductility":[c(a), c(1.25)],"minimum_factor":c(0.75)});
        v
    };
    let support = q * l * l / 8.0;
    let id = check(&host, "Contínua", "concrete_beam", value(0.85, 0.44));
    let r = one(&host, slender(), id);
    let Some(CheckDetail::Concrete(d)) = &r.detail else {
        panic!("{r:#?}")
    };
    let red = find(&r, "redistribuição de momentos");
    let x = d.sections[0].capacity.neutral_axis_ratio.unwrap();
    // O apoio passa a 0,85 e o cortante segue o equilíbrio do vão.
    let v = r
        .verifications
        .iter()
        .filter(|v| v.name == "flexão com força normal")
        .map(|v| v.demand.unwrap())
        .fold(0.0, f64::max);
    close(v, 0.85 * support, 1e-6);
    let shear = d.shear.iter().map(|s| s.shear_n.abs()).fold(0.0, f64::max);
    close(shear, q * l / 2.0 + 0.85 * support / l, 1e-6);
    assert_eq!(red.state == CheckState::Satisfies, 0.85 >= 0.44 + 1.25 * x);
    // Exigência não cumprida impede; sem limites declarados nem é gravada.
    basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Contínua","kind":{"concrete_beam":value(0.74, 0.0)}}})).unwrap();
    assert_eq!(
        find(&one(&host, slender(), id), "redistribuição de momentos").state,
        CheckState::DoesNotSatisfy
    );
    let mut missing = value(0.85, 0.44);
    missing
        .as_object_mut()
        .unwrap()
        .remove("redistribution_limits");
    assert!(basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Contínua","kind":{"concrete_beam":missing}}})).is_err());
    // Só um dos vãos: o nó ligaria barra de fora.
    let mut half = value(0.85, 0.44);
    half["stretches"] = json!([half["stretches"][0]]);
    basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Contínua","kind":{"concrete_beam":half}}})).unwrap();
    assert_eq!(one(&host, slender(), id).state, CheckState::OutOfDomain);
}

/// Balanço em T com V, T e V+T e troca da combinação governante.
#[test]
fn cantilever_t_beam_with_shear_and_torsion_changes_the_governing_combination() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let project = edit(
        &host,
        json!({"edit":"add_material","material":{"name":"Concreto","family":"concrete","elastic_modulus":{"value":30.0,"unit":"gigapascal"},"density":{"value":RHO,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    let section = Uuid::new_v4();
    let t = json!([
        [-0.15, 0.0],
        [0.15, 0.0],
        [0.15, 0.5],
        [0.4, 0.5],
        [0.4, 0.6],
        [-0.4, 0.6],
        [-0.4, 0.5],
        [-0.15, 0.5]
    ]);
    let shape = json!({"kind":"polygon","section":{"exterior_m":t,"holes_m":[]}});
    edit(
        &host,
        json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":"Seção","source":{"publisher":"Prumo ensaio","reference":"Dimensões","edition":"1","revision":"1","data_license":"Dado original","original_record":null},"applicability":[],"customization":null,"payload":{"kind":"section","shape":shape}}}),
    );
    let ids = (project.model.materials[0].id, section);
    let (m, a, _) = member(&host, "beam", ids, at([0.0; 3]), at([3.0, 0.0, 0.0]));
    support(&host, a, [true; 6]);
    let point = |force: f64, e: f64| json!([{"member_point":{"member_id":m,"distance_m":3.0,"force_n":[0.0, 0.0, force],"eccentricity_m":[0.0, e, 0.0]}}]);
    put(
        &host,
        "action",
        action(
            "Permanente",
            "permanent_finish",
            "permanent",
            point(-30.0e3, 0.0),
        ),
    );
    put(
        &host,
        "action",
        action("Uso", "occupancy", "variable", point(-60.0e3, 0.0)),
    );
    put(
        &host,
        "action",
        action(
            "Fachada",
            "variable_equipment",
            "variable",
            point(-30.0e3, 0.8),
        ),
    );
    let group = host.design_basis().unwrap().basis.actions[1..]
        .iter()
        .map(|a| a.id)
        .collect::<Vec<_>>();
    put(
        &host,
        "group",
        json!({"name":"um por vez","kind":"exclusive","action_ids":group}),
    );
    let rule = put_rule(
        &host,
        "última",
        "ultimate_normal",
        1.0,
        &[("occupancy", 1.0, 0.5), ("variable_equipment", 1.0, 0.5)],
        None,
    );
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let bars = json!([
        rebar(-0.35, 0.55, 0.016),
        rebar(-0.1, 0.55, 0.025),
        rebar(0.0, 0.55, 0.025),
        rebar(0.1, 0.55, 0.025),
        rebar(0.35, 0.55, 0.016),
        rebar(-0.1, 0.05, 0.016),
        rebar(0.1, 0.05, 0.016)
    ]);
    let value = |torsion: Option<Value>, spacing: f64| {
        let mut v = beam_check(
            concrete,
            rule,
            json!([{"name":"balanço","member_id":m,"start_m":0.0,"end_m":3.0,"bars":bars,"stirrups":{"diameter_m":0.01,"legs":2,"spacing_m":spacing}}]),
        );
        v["outline_m"] = t.clone();
        v["effective_flange_m"] = c(0.8);
        v["web_width_m"] = json!(0.3);
        if let Some(t) = torsion {
            v["torsion"] = t;
        }
        v
    };
    let equilibrium = json!({"kind":{"equilibrium":{}},"strut_factor":c(0.5),"interaction_limit":c(1.0),"minimum_wall_ratio":c(1.0)});
    // Sem modelo, a torção fica pendente e aparece.
    let id = check(&host, "Balanço", "concrete_beam", value(None, 0.1));
    assert_eq!(
        find(&one(&host, slender(), id), "torção").state,
        CheckState::IncompleteData
    );
    basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Balanço","kind":{"concrete_beam":value(Some(equilibrium.clone()), 0.1)}}})).unwrap();
    let r = one(&host, slender(), id);
    let label = |name: &str| {
        r.rules[0].expressions[r.rules[0]
            .combinations
            .iter()
            .position(|c| c.id == find(&r, name).combination)
            .unwrap()]
        .clone()
    };
    // V governa com o uso; V+T e os estribos, com a fachada excêntrica.
    let strut = r
        .verifications
        .iter()
        .find(|v| v.name == "biela comprimida, cortante")
        .unwrap();
    close(strut.demand.unwrap(), 90.0e3, 1e-6);
    assert!(label("biela comprimida, cortante com").contains("Fachada"));
    assert!(label("estribos").contains("Fachada"));
    // θ = 45°: he = 0,1; Ae = 0,2·0,5; ue = 1,4; T = 24 kN·m, V = 60 kN.
    close(
        find(&r, "biela comprimida, cortante com").demand.unwrap(),
        60.0e3 / (0.25 * 20.0e6 * 0.3 * 0.55) + 24.0 / 100.0,
        1e-6,
    );
    let leg = PI * 25.0e-6 / 0.1;
    let concrete_part = 0.6 * 1.4e6 * 0.3 * 0.55;
    close(
        find(&r, "estribos").utilisation.unwrap(),
        (24.0e3 / (2.0 * 0.1 * 400.0e6)
            + (60.0e3_f64 - concrete_part).max(0.0) / (2.0 * 0.495 * 400.0e6))
            / leg,
        1e-6,
    );
    // Flexão: M = 270 kN·m no engaste com o uso, sem a torção dele.
    let v = find(&r, "flexão com força normal");
    assert!(v.state == CheckState::Satisfies || v.state == CheckState::DoesNotSatisfy);
    close(v.demand.unwrap(), 270.0e3, 1e-6);
    // Só a fachada: a treliça da torção pede tração longitudinal na flexão.
    let alone = put_rule(
        &host,
        "fachada",
        "ultimate_normal",
        1.0,
        &[("occupancy", 0.0, 0.0), ("variable_equipment", 1.0, 0.5)],
        None,
    );
    let mut only = value(Some(equilibrium), 0.1);
    only["rule_id"] = json!(alone);
    basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Balanço","kind":{"concrete_beam":only}}})).unwrap();
    let r = one(&host, slender(), id);
    let Some(CheckDetail::Concrete(d)) = &r.detail else {
        panic!("{r:#?}")
    };
    close(
        d.sections[0].capacity.demand.n,
        24.0e3 * 1.4 / (2.0 * 0.1),
        1e-6,
    );
}

fn column_check(concrete: Uuid, rule: Uuid, member: Uuid, le: f64, sections: Value) -> Value {
    let length = json!({"length_m":le,"hypothesis":"engaste na base e topo livre","reference":c(1.0)["reference"]});
    json!({"concrete_id":concrete,"rule_id":rule,"member_id":member,"stretches":sections,"stirrup_diameter_m":0.005,"restraint":if le > 4.0 { "fixed_at_start" } else { "between_nodes" },"length_y":length,"length_z":length,
        "limits":{"neglect_slenderness":c(35.0),"maximum_slenderness":c(140.0),"minimum_eccentricity":[c(0.015), c(0.03)],"minimum_steel_ratio":c(0.004),"maximum_steel_ratio":c(0.08)},
        "curvature_method":{"numerator":c(0.005),"offset":c(0.5),"maximum":c(0.005),"shape":c(10.0),"uniform_moment":[c(0.6), c(0.4), c(0.4)],"maximum_slenderness":c(90.0)},"refined":true})
}

/// Pilar em balanço: curto, esbelto, muito esbelto, força normal quase nula,
/// biaxial, seção variável e a exigência do efeito global.
#[test]
fn columns_match_hand_values_and_keep_the_methods_in_their_domain() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let ids = setup(&host, 0.4, 0.4);
    let height = 4.0;
    let (m, base, _) = member(&host, "column", ids, at([0.0; 3]), at([0.0, 0.0, height]));
    support(&host, base, [true; 6]);
    let (p, hx, hy) = (500.0e3, 9.0e3, 6.0e3);
    put(
        &host,
        "action",
        action(
            "Permanente",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":m,"distance_m":height,"force_n":[0.0, 0.0, -p]}}]),
        ),
    );
    put(
        &host,
        "action",
        action(
            "Vento",
            "wind",
            "variable",
            json!([{"member_point":{"member_id":m,"distance_m":height,"force_n":[hx, hy, 0.0]}}]),
        ),
    );
    let rule = put_rule(
        &host,
        "última",
        "ultimate_normal",
        1.0,
        &[("wind", 1.0, 0.5)],
        None,
    );
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let e = FACE;
    let bars = |d: f64| {
        json!([
            rebar(e, e, d),
            rebar(0.4 - e, e, d),
            rebar(0.4 - e, 0.4 - e, d),
            rebar(e, 0.4 - e, d)
        ])
    };
    let section = |d: f64| json!({"outline_m":outline(0.4, 0.4),"bars":bars(d)});
    let single = json!([{"end_fraction":1.0,"section":section(0.025)}]);
    let id = check(
        &host,
        "Pilar",
        "concrete_column",
        column_check(concrete, rule, m, 4.0, single.clone()),
    );
    let again = |v: Value, base: LinearAnalysisOptions| {
        basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Pilar","kind":{"concrete_column":v}}})).unwrap();
        one(&host, base, id)
    };
    let detail = |r: &CheckResult| {
        let Some(CheckDetail::Concrete(d)) = &r.detail else {
            panic!("{r:#?}")
        };
        d.column.clone().unwrap()
    };
    let loaded = |r: &ColumnReport| {
        r.states
            .iter()
            .find(|s| s.start_nm[0].hypot(s.start_nm[1]) > 1.0e4)
            .unwrap()
            .clone()
    };
    let make = |le: f64| column_check(concrete, rule, m, le, single.clone());
    // Entre nós, primeira ordem sem verificação global: fica pendente.
    let r = again(make(4.0), slender());
    assert_eq!(
        find(&r, "efeitos globais").state,
        CheckState::IncompleteData
    );
    // Efeito global contado duas vezes: recusado dos dois lados.
    let mut twice = make(8.0);
    twice["restraint"] = json!("between_nodes");
    let r = again(twice, second_order(slender()));
    assert!(r.state == CheckState::OutOfDomain && r.detail.is_none());
    let r = again(make(8.0), second_order(slender()));
    assert!(r.state == CheckState::OutOfDomain && r.detail.is_none());
    assert_eq!(
        again(make(7.9), slender()).state,
        CheckState::IncompleteData
    );

    // Balanço em primeira ordem, le = 2L: o método local traz tudo.
    let r = again(make(8.0), slender());
    let report = detail(&r);
    let lambda = 8.0 / (0.4 / 12.0_f64.sqrt());
    close(report.slenderness[0], lambda, 1e-9);
    assert!(report.hypothesis[0].contains("engaste") && lambda < 90.0);
    let s = loaded(&report);
    close(s.axial_n, p, 1e-6);
    close(
        s.start_nm[0].hypot(s.start_nm[1]),
        f64::hypot(hx, hy) * height,
        1e-6,
    );
    // Curvatura à mão: ν = 500/(0,16·20000); base e meio do balanço.
    let nu = p / (0.16 * 20.0e6);
    let second = p * 64.0 / 10.0 * (0.005 / (0.4 * (nu + 0.5))).min(0.005 / 0.4);
    let f = s.simplified.unwrap();
    for (total, base) in [(f.my, s.start_nm[0]), (f.mz, s.start_nm[1])] {
        close(total, 0.8 * base + base.signum() * second, 1e-6);
    }
    // Refinado: governa na base, acima da primeira ordem e, neste caso,
    // abaixo da curvatura última declarada.
    let refined = s.refined.as_ref().unwrap();
    assert_eq!((refined.fraction, refined.forces.n), (0.5, f.n));
    let total = |f: &prumo_mechanics::concrete::Forces| f.my.hypot(f.mz);
    let base = s.start_nm[0].hypot(s.start_nm[1]);
    assert!(total(&refined.forces) > 1.05 * base && total(&refined.forces) < total(&f));

    // λ entre 90 e 140: só o refinado; acima, nada.
    assert!(
        detail(&again(make(12.0), slender()))
            .states
            .iter()
            .all(|s| s.simplified.is_none())
    );
    let mut only = make(12.0);
    only["refined"] = json!(false);
    assert_eq!(
        find(&again(only, slender()), "segunda ordem local").state,
        CheckState::OutOfDomain
    );
    let r = again(make(17.0), slender());
    assert_eq!(
        find(&r, "esbeltez máxima").state,
        CheckState::DoesNotSatisfy
    );
    assert!(detail(&r).states.is_empty());

    // Curto e preso entre os nós, com o efeito global na análise: sem
    // segunda ordem local, só extremidades e momento mínimo.
    let r = again(make(2.0), second_order(slender()));
    let s = loaded(&detail(&r));
    let (big, small) = if s.start_nm[0].abs() > s.end_nm[0].abs() {
        (s.start_nm[0], s.end_nm[0])
    } else {
        (s.end_nm[0], s.start_nm[0])
    };
    close(s.simplified.unwrap().my, 0.6 * big + 0.4 * small, 1e-9);
    close(
        find(&r, "momento mínimo").demand.unwrap(),
        p * (0.015 + 0.03 * 0.4),
        1e-9,
    );

    // Seção variável: o simplificado não vale; o refinado usa cada trecho.
    let varied = json!([{"end_fraction":0.5,"section":section(0.032)},{"end_fraction":1.0,"section":section(0.016)}]);
    let r = again(column_check(concrete, rule, m, 8.0, varied), slender());
    assert!(
        detail(&r)
            .states
            .iter()
            .all(|s| s.simplified.is_none() && s.refined.is_some())
    );
    assert_eq!(
        r.verifications
            .iter()
            .filter(|v| v.name == "armadura mínima")
            .count(),
        2
    );

    // Fluência aumenta o efeito refinado.
    let at = |creep: Option<f64>| {
        let mut v = make(8.0);
        if let Some(k) = creep {
            v["creep"] = json!({"coefficient":c(k)});
        }
        detail(&again(v, slender()))
            .states
            .iter()
            .filter_map(|s| s.refined.as_ref())
            .map(|s| s.deflection_m[0].abs())
            .fold(0.0, f64::max)
    };
    assert!(at(Some(1.0)) > 1.2 * at(None));
}

/// Força normal quase nula e o pilar de transição com esforços de montagem.
#[test]
fn low_axial_force_and_locked_in_forces_are_kept() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let ids = setup(&host, 0.4, 0.4);
    let node = |id: Uuid| json!({"point":"node","node_id":id});
    // Pórtico engastado: a viga é executada depois e recebe a carga parcial.
    let (c1, a, b) = member(&host, "column", ids, at([0.0; 3]), at([0.0, 0.0, 4.0]));
    let (c2, d, e) = member(
        &host,
        "column",
        ids,
        at([6.0, 0.0, 0.0]),
        at([6.0, 0.0, 4.0]),
    );
    let (v1, _, _) = member(&host, "beam", ids, node(b), node(e));
    let s = [support(&host, a, [true; 6]), support(&host, d, [true; 6])];
    let top = put(
        &host,
        "action",
        action(
            "Topo",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":c1,"distance_m":4.0,"force_n":[15.0e3, 0.0, -1.0e3]}}]),
        ),
    );
    let rule = put_rule(&host, "última", "ultimate_normal", 1.0, &[], None);
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    // A carga entra antes da viga: o pilar 1 fica com todo o momento.
    let plan = put(
        &host,
        "stage_plan",
        json!({"name":"Montagem","justification":"Ensaio.","end_time_days":10.0,"step_grading":1.0,"stages":[
        {"name":"pilares","time_days":0.0,"activate_members":[{"member_id":c1,"age_days":28.0},{"member_id":c2,"age_days":28.0}],"activate_supports":s,"actions":[{"action_id":top,"factor":1.0}],"steps_after":1},
        {"name":"viga","time_days":5.0,"activate_members":[{"member_id":v1,"age_days":28.0}],"steps_after":1}]}),
    );
    let bars = json!([
        rebar(FACE, FACE, 0.02),
        rebar(0.4 - FACE, FACE, 0.02),
        rebar(0.4 - FACE, 0.4 - FACE, 0.02),
        rebar(FACE, 0.4 - FACE, 0.02)
    ]);
    let sections =
        json!([{"end_fraction":1.0,"section":{"outline_m":outline(0.4, 0.4),"bars":bars}}]);
    let mut value = column_check(concrete, rule, c1, 4.0, sections);
    let id = check(&host, "Transição", "concrete_column", value.clone());
    let base = second_order(slender());
    let state = |r: &CheckResult| {
        let Some(CheckDetail::Concrete(d)) = &r.detail else {
            panic!("{r:#?}")
        };
        d.column.as_ref().unwrap().states[0].clone()
    };
    let r = one(&host, base.clone(), id);
    let plain = state(&r);
    // Quase sem força normal a seção trabalha à flexão e a conta fecha.
    assert!(plain.axial_n < 20.0e3 && plain.refined.is_some());
    value["locked_in"] = json!({"stage_plan_id":plan,"factor":c(1.0)});
    basis(&host, json!({"operation":"put_check","id":id,"check":{"name":"Transição","kind":{"concrete_column":value}}})).unwrap();
    let with = state(&one(&host, base, id));
    let locked = with.locked_in.unwrap();
    // Na sequência o pilar 1 é um balanço: M = 15 kN × 4 m na base e N = 1 kN.
    let total = with.start_nm[0].hypot(with.start_nm[1]);
    close(total, 60.0e3, 0.01);
    close(with.start_nm[0], plain.start_nm[0] + locked[0].my, 1e-9);
    assert!(plain.start_nm[0].hypot(plain.start_nm[1]) < 0.9 * 60.0e3);
    // A força normal também é a da sequência: só o 1 kN do topo.
    assert!((plain.axial_n - 1.0e3).abs() > 500.0);
    close(with.axial_n, 1.0e3, 0.05);
}

fn explore(host: &ProjectService, q: Value) -> ResultsView {
    host.explore_results(&serde_json::from_value(q).unwrap())
        .unwrap()
}

/// Extremo com concomitantes, troca de combinação, corte, deformada com
/// escala e unidade, e obsolescência.
#[test]
fn exploration_recovers_concurrent_forces_and_never_mixes_combinations() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, false);
    let on = |q: f64| json!([line(b.members[0], q), line(b.members[1], q)]);
    let pull = json!([{"member_point":{"member_id":b.members[1],"distance_m":SPAN / 2.0,"force_n":[50.0e3, 0.0, 0.0]}}]);
    put(
        &host,
        "action",
        action("Permanente", "permanent_finish", "permanent", on(-4.0e3)),
    );
    put(
        &host,
        "action",
        action("Uso", "occupancy", "variable", on(-6.0e3)),
    );
    let pull = put(
        &host,
        "action",
        action("Tração", "variable_equipment", "variable", pull),
    );
    let rule = put_rule(
        &host,
        "última",
        "ultimate_normal",
        1.4,
        &[("occupancy", 1.5, 0.5), ("variable_equipment", 1.5, 0.6)],
        None,
    );
    assert!(
        host.explore_results(
            &serde_json::from_value(json!({"source":{"combination":{}},"component":"my"})).unwrap()
        )
        .is_err(),
        "nada calculado"
    );
    let report = combine(&host, Enumeration::Full);
    let o = combinations(&report);
    let envelope = o.rules[0]
        .members
        .iter()
        .find(|m| m.member == b.members[0].to_string())
        .unwrap();
    let query = |extra: Value| {
        let mut q = json!({"source":{"combination":{"rule_id":rule}},"component":"my"});
        for (k, v) in extra.as_object().unwrap() {
            q[k] = v.clone();
        }
        q
    };
    let v = explore(
        &host,
        query(
            json!({"extreme":"minimum","member_ids":[b.members[0]],"cut":{"member_id":b.members[0],"x_m":SPAN / 2.0}}),
        ),
    );
    let e = v.extreme.as_ref().unwrap();
    let g = &envelope.minimum[4];
    assert_eq!(
        (e.value.combination.as_str(), e.value.x_m),
        (g.combination.as_str(), g.x_m)
    );
    e.value
        .concurrent
        .iter()
        .zip(g.concurrent)
        .for_each(|(a, b)| assert!((a - b).abs() < 1.0e-6 * g.value.abs()));
    // À mão: 1,4·4 + 1,5·6 kN/m; a tração acompanhante entra ou não junto.
    let q = 1.4 * 4.0e3 + 1.5 * 6.0e3;
    close(e.value.value, -q * SPAN * SPAN / 8.0, TOL);
    let at = o.rules[0]
        .combinations
        .iter()
        .position(|c| c.id == g.combination)
        .unwrap();
    assert!(at > 0 && v.source_label.ends_with(&o.rules[0].expressions[at]));
    let cut = v.cut.as_ref().unwrap();
    assert_eq!(cut.concurrent, e.value.concurrent);
    assert_eq!(v.diagrams.len(), 1);
    // Outra combinação: valores, legenda e rótulo são só dela.
    let mut seen = std::collections::BTreeSet::new();
    for choice in v.choices.clone() {
        let w = explore(&host, json!({"source":choice.source,"component":"n"}));
        let l = w.legend.as_ref().unwrap();
        assert_eq!(
            (l.source.as_str(), w.source_label.as_str()),
            (choice.label.as_str(), choice.label.as_str())
        );
        let factor = if choice.label.contains("1.5·Tração") {
            1.5
        } else if choice.label.contains("Tração") {
            0.9
        } else {
            0.0
        };
        assert!(
            (l.maximum - factor * 50.0e3).abs() < 1.0e-3,
            "{} {}",
            choice.label,
            l.maximum
        );
        assert!(w.extreme.is_none() && w.legend.as_ref().unwrap().unit == "N");
        seen.insert(choice.label);
    }
    assert_eq!(seen.len(), o.rules[0].combinations.len());
    // Deformada: física em metros, desenho com a escala pedida.
    let w = explore(
        &host,
        json!({"source":v.source,"component":"my","deformation_scale":100.0}),
    );
    let d = &w.deformed;
    assert_eq!((d.graphic_scale, d.unit.as_str()), (100.0, "m"));
    let exact = 5.0 * q * SPAN.powi(4) / (384.0 * E * INERTIA);
    close(d.maximum_m, exact, 1e-5);
    assert!(
        d.caption.contains("100")
            && d.caption.contains("mm")
            && d.maximum_node == b.middle.to_string()
    );
    let m = d
        .members
        .iter()
        .find(|m| m.member_id == b.members[0].to_string())
        .unwrap();
    // Quarto do vão: 57/6144 q·L⁴/EI, ponto entre nós.
    let k = m.displacement_m.len() / 2;
    close(
        -m.displacement_m[k][2],
        57.0 * q * SPAN.powi(4) / (6144.0 * E * INERTIA),
        1e-4,
    );
    close(m.drawn_m[k][2], 100.0 * m.displacement_m[k][2], 1e-9);
    // Toda explicação com número aponta objeto, revisão e evidência.
    assert!(w.explanations.len() == 1 && v.explanations.len() == 3);
    for x in &v.explanations {
        assert!(
            !x.object_id.is_empty()
                && x.revision == report.project_revision
                && Some(&x.result_sha256) == report.result_sha256.as_ref()
                && x.record_id == report.record_id
        );
    }
    // Regra só com variável: sem ela atuando, os diagramas são nulos.
    let empty = put_rule(
        &host,
        "vazia",
        "ultimate_normal",
        0.0,
        &[("occupancy", 1.5, 0.5), ("variable_equipment", 1.5, 0.6)],
        None,
    );
    combine(&host, Enumeration::Full);
    let w = explore(
        &host,
        json!({"source":{"combination":{"rule_id":empty}},"component":"my"}),
    );
    assert_eq!(w.diagrams.len(), 2);
    let l = w.legend.unwrap();
    assert!(l.minimum == 0.0 && l.maximum == 0.0 && w.deformed.maximum_m == 0.0);
    basis(&host, json!({"operation":"remove","id":empty})).unwrap();
    combine(&host, Enumeration::Full);
    let none = explore(&host, query(json!({"material":"steel"})));
    assert!(none.diagrams.is_empty() && none.legend.is_none());
    let bad = |q: Value| {
        host.explore_results(&serde_json::from_value(q).unwrap())
            .unwrap_err()
            .to_string()
    };
    assert!(bad(query(json!({"cut":{"member_id":b.members[0],"x_m":4.01}}))).contains("Corte"));
    assert!(
        bad(json!({"source":{"combination":{"combination":"C99999"}},"component":"my"}))
            .contains("inexistente")
    );
    // Mudou a base: o valor antigo fica marcado e não serve à emissão.
    assert!(v.evidence.current && !v.emission.allowed);
    let mut changed = action(
        "Tração",
        "variable_equipment",
        "variable",
        json!([{"member_point":{"member_id":b.members[1],"distance_m":1.0,"force_n":[50.0e3, 0.0, 0.0]}}]),
    );
    changed["duration"] = json!("long");
    basis(
        &host,
        json!({"operation":"put_action","id":pull,"action":changed}),
    )
    .unwrap();
    let old = explore(&host, query(json!({"extreme":"minimum"})));
    assert!(
        !old.evidence.current
            && !old.emission.allowed
            && old.project_revision > old.evidence.calculated_revision
    );
    assert!(
        old.emission
            .reasons
            .iter()
            .any(|r| r.starts_with("result_outdated"))
    );
    assert!(
        old.explanations
            .iter()
            .all(|x| x.text.ends_with("Resultado desatualizado."))
    );
    // Um pedido recusado apaga a vista em vez de manter a anterior.
    basis(&host, json!({"operation":"remove","id":rule})).unwrap();
    assert_eq!(combine(&host, Enumeration::Full).status, "refused");
    assert!(
        host.explore_results(&serde_json::from_value(query(json!({}))).unwrap())
            .is_err()
    );
}

/// Segunda ordem, etapas e filtro de estado das verificações.
#[test]
fn exploration_covers_second_order_stages_and_check_states() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let m = mast(&host, 0.4, 500.0e3, 20.0e3);
    let report = design(
        &host,
        DesignRequest::Combinations(CombinationOptions {
            base: second_order(slender()),
            rule_ids: vec![],
            enumeration: Enumeration::Full,
        }),
    );
    let envelope = combinations(&report).rules[0]
        .members
        .iter()
        .find(|x| x.member == m.columns[0].to_string())
        .unwrap()
        .clone();
    for (k, name) in [(4, "my"), (5, "mz")] {
        let v = explore(
            &host,
            json!({"source":{"combination":{}},"component":name,"extreme":"maximum","member_ids":[m.columns[0]]}),
        );
        assert_eq!(
            v.extreme.unwrap().value.concurrent,
            envelope.maximum[k].concurrent
        );
    }
    check(
        &host,
        "Estabilidade",
        "stability",
        stability(&m, json!({"global_moment":{}}), 1.1, 1.3),
    );
    run_checks(&host, slender(), &[]);
    let v = explore(
        &host,
        json!({"source":{"combination":{}},"component":"n","check_state":"satisfies"}),
    );
    let c = v.checks.unwrap();
    assert!(
        c.evidence.current
            && c.checks[0]
                .verifications
                .iter()
                .all(|v| v.state == CheckState::Satisfies)
            && !c.checks[0].verifications.is_empty()
    );
    assert!(
        v.explanations
            .iter()
            .any(|x| x.text.contains("momento global em x")
                && x.text.contains("tabela do teste")
                && x.result_sha256 == c.evidence.result_sha256)
    );
    let v = explore(
        &host,
        json!({"source":{"combination":{}},"component":"n","check_state":"not_converged"}),
    );
    assert!(v.checks.unwrap().checks.is_empty());
    // Etapas: cada estado é uma vista própria.
    let first = host.design_basis().unwrap().basis.actions[0].id;
    let supports: Vec<Uuid> = prumo_domain::mechanics::state(&host.read().unwrap())
        .unwrap()
        .supports
        .iter()
        .map(|s| s.id)
        .collect();
    let plan = put(
        &host,
        "stage_plan",
        json!({"name":"Única","justification":"Ensaio.","end_time_days":2.0,"step_grading":1.0,"stages":[
        {"name":"base","time_days":0.0,"activate_members":m.columns.map(|c| json!({"member_id":c,"age_days":28.0})),"activate_supports":supports,"steps_after":1},
        {"name":"carga","time_days":1.0,"actions":[{"action_id":first,"factor":1.0}],"steps_after":1}]}),
    );
    design(
        &host,
        DesignRequest::Stages(StageOptions {
            base: slender(),
            plan_id: plan,
        }),
    );
    let at = |index: usize| {
        explore(
            &host,
            json!({"source":{"stage":{"index":index}},"component":"n"}),
        )
    };
    let count = at(0).choices.len();
    assert!(at(0).legend.unwrap().minimum.abs() < 1.0e-6);
    let last = at(count - 1);
    close(last.legend.as_ref().unwrap().minimum, -1.0e6, TOL);
    assert!(
        last.source_label.starts_with("carga") && last.legend.unwrap().source == last.source_label
    );
}

/// Viga de dois trechos com 2 barras embaixo e 2 em cima (PRU-048).
pub fn beam_check_value(
    concrete: Uuid,
    rule: Uuid,
    members: [Uuid; 2],
    bottom: f64,
    top: f64,
) -> Value {
    beam_check(
        concrete,
        rule,
        json!([
            stretch("T1", members[0], bottom, top),
            stretch("T2", members[1], bottom, top)
        ]),
    )
}
