//! PRU-051: detalhamento de armaduras de vigas. Referências à mão, sem o
//! motor:
//! - viga contínua de dois vãos de 6 m, seções 0,2 x 0,5 m e 0,2 x 0,4 m
//!   com fundo alinhado, 20 kN/m: vãos iguais, momento no apoio central
//!   −q·L²/8 = −90 kN·m (independe das inércias) e reação de extremidade
//!   3·q·L/8 = 45 kN;
//! - balanço de 4,5 m engastado, 20 kN/m: M(x) = −q·(L − x)²/2 e
//!   V(x) = q·(L − x);
//! - lb = φ/4·fyd/fbd; força na face do apoio M/z + V·cot θ/2 com
//!   z = 0,9·d e θ = 45°; momento resistente por equilíbrio da seção com
//!   parábola-retângulo (`hand_moment`).
use super::checks::{check, concrete_input, find, hand_moment, one, put_rule};
use super::*;
use prumo_app::design::DesignKind;
use prumo_mechanics::verification::{CheckState, Verification};
use std::f64::consts::PI;

const L: f64 = 6.0;
const Q: f64 = 20.0e3;
const FYD: f64 = 400.0e6;
const BOND: f64 = 2.5e6;
const HOOK: f64 = 0.7;

struct Line {
    host: ProjectService,
    spans: Vec<Uuid>,
    nodes: Vec<Uuid>,
    rule: Uuid,
    concrete: Uuid,
}

fn line(directory: &tempfile::TempDir) -> Line {
    let host = service(directory);
    let first = setup(&host, 0.2, 0.5);
    let second = setup(&host, 0.2, 0.4);
    let (a, na, nb) = member(&host, "beam", first, at([0.0, 0.0, 0.0]), at([L, 0.0, 0.0]));
    let (b, _, nc) = member(
        &host,
        "beam",
        second,
        json!({"point":"node","node_id":nb}),
        at([2.0 * L, 0.0, 0.0]),
    );
    support(&host, na, [true, true, true, true, false, false]);
    support(&host, nb, [false, true, true, false, false, false]);
    support(&host, nc, [false, true, true, false, false, false]);
    load(&host, &[a, b], L);
    Line {
        rule: put_rule(&host, "ELU", "ultimate_normal", 1.0, &[], None),
        concrete: put(&host, "concrete", concrete_input(30.0e6)),
        host,
        spans: vec![a, b],
        nodes: vec![na, nb, nc],
    }
}

fn load(host: &ProjectService, members: &[Uuid], length: f64) {
    let one = |m: &Uuid| json!({"member_line":{"member_id":m,"start_m":0.0,"end_m":length,"start_n_per_m":[0.0, 0.0, -Q],"end_n_per_m":[0.0, 0.0, -Q]}});
    let loads: Vec<Value> = members.iter().map(one).collect();
    put(
        host,
        "action",
        action("Carga", "permanent_finish", "permanent", json!(loads)),
    );
}

fn bar(line: &str, diameter: f64, start: f64, end: f64, hooks: [f64; 2]) -> Value {
    json!({"line":line,"diameter_m":diameter,"start_m":start,"end_m":end,"hooks_m":hooks})
}

/// Fundo 2φ20 de ponta a ponta com ganchos; negativo 2φ25 de 3 a 9 m.
fn base_bars() -> Vec<Value> {
    vec![
        bar("B1", 0.02, 0.0, 2.0 * L, [0.2, 0.2]),
        bar("B2", 0.02, 0.0, 2.0 * L, [0.2, 0.2]),
        bar("U1", 0.025, 3.0, 9.0, [0.0, 0.0]),
        bar("U2", 0.025, 3.0, 9.0, [0.0, 0.0]),
    ]
}

fn coefficients(value: &mut Value, least: f64) {
    let extra = json!({"shear":{"strut_factor":c(0.25),"concrete_factor":c(0.6),"tensile_strength_pa":c(1.4e6),"strut_angle_deg":c(45.0),"lever_arm_ratio":c(0.9),"maximum_stirrup_stress_pa":c(400.0e6),"minimum_ratio":c(0.001),
            "spacing_low":[c(0.6), c(0.3)],"spacing_high":[c(0.3), c(0.2)],"spacing_change":c(0.67)},
        "bond_strength_pa":c(BOND),"hook_factor":c(HOOK),"minimum_hook_diameters":c(5.0),"lap_factor":c(1.5),"lap_region_factor":c(1.3),"maximum_lapped_fraction":c(0.5),
        "clear_spacing_m":c(0.025),"maximum_stirrup_spacing_m":c(0.3),"minimum_support_anchorage_m":c(least),
        "steel_density_kg_m3":c(7850.0)});
    for (k, x) in extra.as_object().unwrap() {
        value[k] = x.clone();
    }
}

fn detail(m: &Line, bars: Vec<Value>, widths: [f64; 3], least: f64) -> Value {
    let mut value = json!({"concrete_id":m.concrete,"rule_id":m.rule,
        "spans":[{"member_id":m.spans[0],"outline_m":[[0.0,0.0],[0.2,0.0],[0.2,0.5],[0.0,0.5]],"web_width_m":0.2},
            {"member_id":m.spans[1],"outline_m":[[0.0,0.0],[0.2,0.0],[0.2,0.4],[0.0,0.4]],"web_width_m":0.2}],
        "lines":[{"name":"B1","position_m":[0.05,0.05]},{"name":"B2","position_m":[0.15,0.05]},
            {"name":"U1","position_m":[0.05,0.35]},{"name":"U2","position_m":[0.15,0.35]},
            {"name":"X","position_m":[0.06,0.05]},{"name":"T","position_m":[0.05,0.45]}],
        "bars":bars,
        "stirrups":[{"start_m":0.0,"end_m":2.0 * L,"stirrups":{"diameter_m":0.008,"legs":2,"spacing_m":0.15}}],
        "supports":[{"node_id":m.nodes[0],"width_m":widths[0]},{"node_id":m.nodes[1],"width_m":widths[1]},{"node_id":m.nodes[2],"width_m":widths[2]}]});
    coefficients(&mut value, least);
    value
}

fn report(r: &CheckResult) -> &BeamDetailingDetail {
    match &r.detail {
        Some(CheckDetail::BeamDetailing(d)) => d,
        other => panic!("{other:?} {:#?}", r.verifications),
    }
}

fn failing(r: &CheckResult) -> Vec<&Verification> {
    r.verifications
        .iter()
        .filter(|v| v.state != CheckState::Satisfies)
        .collect()
}

fn lb(diameter: f64) -> f64 {
    diameter / 4.0 * FYD / BOND
}

fn area(diameter: f64) -> f64 {
    PI * diameter * diameter / 4.0
}

/// Flexão governante de um vão (o resultado guarda a pior por elemento).
fn flexure<'a>(r: &'a CheckResult, span: &str) -> &'a Verification {
    r.verifications
        .iter()
        .find(|v| v.name == "flexão com barras efetivas" && v.element == span)
        .unwrap_or_else(|| panic!("flexão em {span}: {:#?}", r.verifications))
}

#[test]
fn continuous_beam_with_a_step_schedule_and_drawing() {
    let directory = tempfile::tempdir().unwrap();
    let m = line(&directory);
    let id = check(
        &m.host,
        "Viga",
        "beam_detailing",
        detail(&m, base_bars(), [0.3, 0.3, 0.3], 0.1),
    );
    let r = one(&m.host, LinearAnalysisOptions::default(), id);
    assert_eq!(r.state, CheckState::Satisfies, "{:#?}", failing(&r));
    let d = report(&r);
    close(d.length_m, 2.0 * L, 1e-12);
    // Governa o apoio central nos dois vãos: na face, a 0,15 m do nó,
    // |M| = 78,975 kN·m e |V| = 72 kN; deslocado de z/2 = 0,1575 m passaria
    // de 90 e fica no máximo do mesmo sinal, q·L²/8 = 90 kN·m, o mesmo do
    // nó. Em cima 2φ25 a d = 0,35 m, embaixo 2φ20 a 0,05 m, nos dois vãos.
    let resistance = hand_moment(0.2, 0.35, 0.05, 2.0 * area(0.025), 2.0 * area(0.02));
    for span in ["vão 1", "vão 2"] {
        let v = flexure(&r, span);
        assert!((v.x_m.unwrap() - L).abs() <= 0.15 + 1e-9, "{v:?}");
        close(v.demand.unwrap(), Q * L * L / 8.0, 1e-6);
        close(v.limit.unwrap(), resistance, 1e-5);
    }
    let g = d.governing.as_ref().unwrap();
    assert!((g.position_m - L).abs() <= 0.15 + 1e-9, "{g:?}");
    close(g.effective_depth_m, 0.35, 1e-9);
    assert!(g.effective_lines.contains(&"U1".to_string()));
    // Lista: N1 = 2 φ20 de 12 + 0,2 + 0,2 m; N2 = 2 φ25 de 6 m.
    assert_eq!(d.marks.len(), 2, "{:?}", d.marks);
    let n1 = &d.marks[0];
    assert_eq!((n1.mark.as_str(), n1.quantity), ("N1", 2));
    close(n1.cut_length_m, 12.4, 1e-12);
    close(n1.mass_kg, 2.0 * 12.4 * area(0.02) * 7850.0, 1e-9);
    let n2 = &d.marks[1];
    assert_eq!((n2.mark.as_str(), n2.quantity), ("N2", 2));
    close(n2.cut_length_m, 6.0, 1e-12);
    close(
        d.total_mass_kg,
        n1.mass_kg + 2.0 * 6.0 * area(0.025) * 7850.0,
        1e-9,
    );
    assert_eq!(d.bars.iter().filter(|b| b.mark == "N1").count(), 2);
    // Desenho: dois vãos, três apoios, quatro barras com marca e bitola.
    let svg = &d.drawing_svg;
    assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
    assert_eq!(svg.matches("<rect").count(), 2);
    assert_eq!(svg.matches("<polygon").count(), 3);
    assert_eq!(svg.matches("<polyline").count(), 4);
    assert_eq!(svg.matches("N1 ø20").count(), 2);
    assert_eq!(svg.matches("N2 ø25").count(), 2);
    assert!(svg.contains("estribos ø8 c/15 cm"));
    // O gancho do fundo sobe para dentro da seção: no SVG, y menor.
    let points: Vec<f64> = svg
        .split("<polyline points=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .split([' ', ','])
        .map(|x| x.parse().unwrap())
        .collect();
    assert!(points[1] < points[3], "{points:?}");
    // Coordenadas com uma casa decimal.
    assert!((points[3] - points[1] - 0.2 * 1000.0 / 12.0).abs() <= 0.1);
    // Cadeias inteiramente ancoradas: negativo de 3 + lb a 9 − lb; fundo
    // com gancho de 0,2 m (≥ 5φ) de 0,7·lb a 12 − 0,7·lb.
    let u = &d.effective["U1"];
    close(u[0][0], 3.0 + lb(0.025), 1e-12);
    close(u[0][1], 9.0 - lb(0.025), 1e-12);
    close(d.effective["B1"][0][0], HOOK * lb(0.02), 1e-12);
    close(d.effective["B1"][0][1], 2.0 * L - HOOK * lb(0.02), 1e-12);
    // Cobrimento pela posição: 0,05 − 0,01 − 0,008 no fundo.
    close(
        r.verifications
            .iter()
            .find(|v| v.name == "cobrimento B1" && v.element == "vão 1")
            .unwrap()
            .demand
            .unwrap(),
        0.05 - 0.01 - 0.008,
        1e-12,
    );
    // Ancoragem no apoio inicial: 0,15 m além da face; a força (M/z mais
    // V/2 na face) pede menos que o mínimo de 0,1 m, que governa.
    let anchor = find(&r, "ancoragem no apoio inicial, face inferior");
    close(anchor.demand.unwrap(), 0.15, 1e-12);
    close(anchor.limit.unwrap(), 0.1, 1e-12);
    // Editar a armadura torna o resultado obsoleto, e a nova execução
    // reflete a edição.
    assert!(
        m.host
            .last_design(DesignKind::Checks)
            .unwrap()
            .unwrap()
            .current
    );
    let mut moved = base_bars();
    moved[2] = bar("U1", 0.025, 3.5, 9.0, [0.0, 0.0]);
    basis(
        &m.host,
        json!({"operation":"put_check","id":id,"check":{"name":"Viga","kind":{"beam_detailing":detail(&m, moved, [0.3, 0.3, 0.3], 0.1)}}}),
    )
    .unwrap();
    assert!(
        !m.host
            .last_design(DesignKind::Checks)
            .unwrap()
            .unwrap()
            .current
    );
    let again = one(&m.host, LinearAnalysisOptions::default(), id);
    close(report(&again).effective["U1"][0][0], 3.5 + lb(0.025), 1e-12);
}

#[test]
fn narrow_supports_and_anchorage_by_the_force() {
    let directory = tempfile::tempdir().unwrap();
    let m = line(&directory);
    let bottom = 2.0 * area(0.02);
    // Apoio de extremidade de 0,1 m: 0,05 m além da face, abaixo do mínimo.
    let id = check(
        &m.host,
        "Estreito",
        "beam_detailing",
        detail(&m, base_bars(), [0.1, 0.3, 0.3], 0.1),
    );
    let r = one(&m.host, LinearAnalysisOptions::default(), id);
    let a = find(&r, "ancoragem no apoio inicial, face inferior");
    assert_eq!(a.state, CheckState::DoesNotSatisfy);
    close(a.demand.unwrap(), 0.05, 1e-12);
    assert_eq!(r.state, CheckState::DoesNotSatisfy);
    // Sem mínimo, governa a força na face (x = 0,1 m): M/z com z = 0,9·0,45
    // mais V·(z/2)/z, vezes 0,7·lb (gancho) sobre As·fyd de 2φ20.
    let id2 = check(
        &m.host,
        "Pela força",
        "beam_detailing",
        detail(&m, base_bars(), [0.2, 0.3, 0.3], 0.001),
    );
    let r2 = one(&m.host, LinearAnalysisOptions::default(), id2);
    let a2 = find(&r2, "ancoragem no apoio inicial, face inferior");
    let x = 0.1;
    let (moment, shear) = (
        3.0 / 8.0 * Q * L * x - Q * x * x / 2.0,
        3.0 / 8.0 * Q * L - Q * x,
    );
    let z = 0.9 * 0.45;
    let force = moment / z + shear / 2.0;
    close(
        a2.limit.unwrap(),
        HOOK * lb(0.02) * force / (bottom * FYD),
        1e-6,
    );
    close(a2.demand.unwrap(), 0.1, 1e-12);
    assert_eq!(a2.state, CheckState::Satisfies);
    // Fundo que não chega ao apoio final.
    let mut short = base_bars();
    short[0] = bar("B1", 0.02, 0.0, 11.5, [0.2, 0.0]);
    short[1] = bar("B2", 0.02, 0.0, 11.5, [0.2, 0.0]);
    let id3 = check(
        &m.host,
        "Curto",
        "beam_detailing",
        detail(&m, short, [0.3, 0.3, 0.3], 0.1),
    );
    let r3 = one(&m.host, LinearAnalysisOptions::default(), id3);
    assert_eq!(
        find(&r3, "ancoragem no apoio final, face inferior").state,
        CheckState::DoesNotSatisfy
    );
    // Apoio intermediário com o fundo interrompido no nó: com 0,1 m de
    // largura a barra passa só 0,05 m da face; com 0,3 m, 0,15 m.
    let mut split = base_bars();
    split.splice(
        0..2,
        [
            bar("B1", 0.02, 0.0, L, [0.2, 0.0]),
            bar("B1", 0.02, L, 2.0 * L, [0.0, 0.2]),
            bar("B2", 0.02, 0.0, L, [0.2, 0.0]),
            bar("B2", 0.02, L, 2.0 * L, [0.0, 0.2]),
        ],
    );
    for (width, beyond, state) in [
        (0.1, 0.05, CheckState::DoesNotSatisfy),
        (0.3, 0.15, CheckState::Satisfies),
    ] {
        let id = check(
            &m.host,
            &format!("Intermediário {width}"),
            "beam_detailing",
            detail(&m, split.clone(), [0.3, width, 0.3], 0.1),
        );
        let r = one(&m.host, LinearAnalysisOptions::default(), id);
        for span in ["vão 1", "vão 2"] {
            let v = find(
                &r,
                &format!("ancoragem no apoio intermediário, {span}, face inferior"),
            );
            close(v.demand.unwrap(), beyond, 1e-9);
            assert_eq!(v.state, state, "{v:?}");
        }
    }
    // Apoio do modelo sem largura declarada, e largura num nó que não é
    // apoio: dados incompletos.
    let mut missing = detail(&m, base_bars(), [0.3, 0.3, 0.3], 0.1);
    missing["supports"].as_array_mut().unwrap().remove(1);
    let id5 = check(&m.host, "Sem apoio", "beam_detailing", missing);
    let r5 = one(&m.host, LinearAnalysisOptions::default(), id5);
    assert_eq!(r5.state, CheckState::IncompleteData);
    assert!(
        r5.verifications[0]
            .note
            .as_ref()
            .unwrap()
            .contains("sem largura declarada")
    );
    // Recusas na gravação: barra contida em outra na mesma posição, três
    // barras sobrepostas e trechos de estribos sobrepostos.
    let refuse = |value: Value, text: &str| {
        let e = basis(
            &m.host,
            json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"Recusada","kind":{"beam_detailing":value}}}),
        )
        .unwrap_err();
        assert!(format!("{e:?}").contains(text), "{e:?}");
    };
    let mut inner = base_bars();
    inner.push(bar("B1", 0.02, 2.0, 3.0, [0.0, 0.0]));
    refuse(detail(&m, inner, [0.3, 0.3, 0.3], 0.1), "contida");
    let mut three = base_bars();
    three.splice(
        0..1,
        [
            bar("B1", 0.02, 0.0, 5.0, [0.0, 0.0]),
            bar("B1", 0.02, 4.0, 8.0, [0.0, 0.0]),
            bar("B1", 0.02, 4.5, 12.0, [0.0, 0.0]),
        ],
    );
    refuse(detail(&m, three, [0.3, 0.3, 0.3], 0.1), "três barras");
    let mut zones = detail(&m, base_bars(), [0.3, 0.3, 0.3], 0.1);
    zones["stirrups"] = json!([{"start_m":0.0,"end_m":7.0,"stirrups":{"diameter_m":0.008,"legs":2,"spacing_m":0.15}},
        {"start_m":6.0,"end_m":12.0,"stirrups":{"diameter_m":0.008,"legs":2,"spacing_m":0.1}}]);
    refuse(zones, "sobrepostos");
    // Fundo interrompido antes das faces do apoio intermediário: nenhuma
    // barra do lado tracionado no meio do vão chega à face.
    let mut away = base_bars();
    away.splice(
        0..2,
        [
            bar("B1", 0.02, 0.0, 5.5, [0.2, 0.0]),
            bar("B1", 0.02, 6.5, 2.0 * L, [0.0, 0.2]),
            bar("B2", 0.02, 0.0, 5.5, [0.2, 0.0]),
            bar("B2", 0.02, 6.5, 2.0 * L, [0.0, 0.2]),
        ],
    );
    let id6 = check(
        &m.host,
        "Longe",
        "beam_detailing",
        detail(&m, away, [0.3, 0.3, 0.3], 0.1),
    );
    let r6 = one(&m.host, LinearAnalysisOptions::default(), id6);
    let none = find(
        &r6,
        "ancoragem no apoio intermediário, vão 1, face inferior",
    );
    assert_eq!(none.state, CheckState::DoesNotSatisfy);
    assert!(none.demand.is_none(), "{none:?}");
    // Largura de apoio maior que o vão: recusada, sem aprovar nada.
    let id4 = check(
        &m.host,
        "Largo",
        "beam_detailing",
        detail(&m, base_bars(), [30.0, 0.3, 0.3], 0.1),
    );
    let r4 = one(&m.host, LinearAnalysisOptions::default(), id4);
    assert_eq!(r4.state, CheckState::IncompleteData);
}

#[test]
fn fixed_end_anchors_the_moment() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let section = setup(&host, 0.2, 0.4);
    let length = 4.5;
    let (beam, root, _) = member(
        &host,
        "beam",
        section,
        at([0.0, 0.0, 0.0]),
        at([length, 0.0, 0.0]),
    );
    support(&host, root, [true; 6]);
    load(&host, &[beam], length);
    let rule = put_rule(&host, "ELU", "ultimate_normal", 1.0, &[], None);
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let value = |width: f64| {
        let mut value = json!({"concrete_id":concrete,"rule_id":rule,
            "spans":[{"member_id":beam,"outline_m":[[0.0,0.0],[0.2,0.0],[0.2,0.4],[0.0,0.4]],"web_width_m":0.2}],
            "lines":[{"name":"S1","position_m":[0.05,0.35]},{"name":"S2","position_m":[0.15,0.35]},
                {"name":"I1","position_m":[0.05,0.05]},{"name":"I2","position_m":[0.15,0.05]}],
            "bars":[bar("S1", 0.025, 0.0, length, [0.3, 0.0]), bar("S2", 0.025, 0.0, length, [0.3, 0.0]),
                bar("I1", 0.01, 0.0, length, [0.0, 0.0]), bar("I2", 0.01, 0.0, length, [0.0, 0.0])],
            "stirrups":[{"start_m":0.0,"end_m":length,"stirrups":{"diameter_m":0.008,"legs":2,"spacing_m":0.15}}],
            "supports":[{"node_id":root,"width_m":width}]});
        coefficients(&mut value, 0.1);
        value
    };
    // F = M/z + V/2 na face, z = 0,9·0,35; exigido 0,7·lb(25)·F/(As·fyd).
    for (width, state) in [
        (0.3, CheckState::DoesNotSatisfy),
        (2.0, CheckState::Satisfies),
    ] {
        let id = check(
            &host,
            &format!("Engaste {width}"),
            "beam_detailing",
            value(width),
        );
        let r = one(&host, LinearAnalysisOptions::default(), id);
        let a = find(&r, "ancoragem no apoio inicial, face superior");
        let face = width / 2.0;
        let (moment, shear) = (Q * (length - face).powi(2) / 2.0, Q * (length - face));
        let force = moment / (0.9 * 0.35) + shear / 2.0;
        close(a.demand.unwrap(), face, 1e-12);
        close(
            a.limit.unwrap(),
            HOOK * lb(0.025) * force / (2.0 * area(0.025) * FYD),
            1e-6,
        );
        assert_eq!(a.state, state, "{a:?}");
        // Com o apoio largo, governa a seção da face (o maior momento fora
        // do apoio): M mais V·z/2, contra 2φ25 a d = 0,35 m com 2φ10 a
        // 0,05 m.
        if width > 1.0 {
            let v = flexure(&r, "vão 1");
            close(v.x_m.unwrap(), face, 1e-12);
            close(v.demand.unwrap(), moment + shear * 0.9 * 0.35 / 2.0, 1e-9);
            close(
                v.limit.unwrap(),
                hand_moment(0.2, 0.35, 0.05, 2.0 * area(0.025), 2.0 * area(0.01)),
                1e-5,
            );
        }
    }
}

#[test]
fn laps_cuts_collisions_and_bars_that_do_not_fit() {
    let directory = tempfile::tempdir().unwrap();
    let m = line(&directory);
    let with = |b1: [Value; 2], b2: [Value; 2]| {
        let mut bars = vec![b1[0].clone(), b1[1].clone(), b2[0].clone(), b2[1].clone()];
        bars.extend(base_bars().into_iter().skip(2));
        bars
    };
    let split = |name: &str, at: f64, lap: f64| {
        [
            bar(name, 0.02, 0.0, at + lap, [0.2, 0.0]),
            bar(name, 0.02, at, 2.0 * L, [0.0, 0.2]),
        ]
    };
    let run = |bars: Vec<Value>, name: &str| {
        let id = check(
            &m.host,
            name,
            "beam_detailing",
            detail(&m, bars, [0.3, 0.3, 0.3], 0.1),
        );
        one(&m.host, LinearAnalysisOptions::default(), id)
    };
    // Emenda de 0,6 m < 1,5·lb = 1,2 m nas duas posições: transpasse curto
    // e fração 1.
    let r = run(with(split("B1", 2.5, 0.6), split("B2", 2.5, 0.6)), "Curta");
    let lap = find(&r, "emenda B1");
    close(lap.demand.unwrap(), 0.6, 1e-12);
    close(lap.limit.unwrap(), 1.5 * lb(0.02), 1e-12);
    assert_eq!(lap.state, CheckState::DoesNotSatisfy);
    assert_eq!(
        find(&r, "emendas na mesma região B1").state,
        CheckState::DoesNotSatisfy
    );
    // Barras cortadas sem emenda em 2,5 e 2,6 m: a seção perde o fundo
    // entre as pontas, e a flexão reprova ali.
    let cut = with(
        [
            bar("B1", 0.02, 0.0, 2.5, [0.2, 0.0]),
            bar("B1", 0.02, 2.6, 2.0 * L, [0.0, 0.2]),
        ],
        [
            bar("B2", 0.02, 0.0, 2.5, [0.2, 0.0]),
            bar("B2", 0.02, 2.6, 2.0 * L, [0.0, 0.2]),
        ],
    );
    let r = run(cut, "Cortada");
    let gap: Vec<_> = r
        .verifications
        .iter()
        .filter(|v| v.name == "flexão com barras efetivas" && v.state != CheckState::Satisfies)
        .collect();
    assert!(!gap.is_empty());
    for v in &gap {
        let x = v.x_m.unwrap();
        assert!(
            x > 2.5 - lb(0.02) - 1e-9 && x < 2.6 + lb(0.02) + 1e-9,
            "{x}"
        );
    }
    // Emendas longas, mas na mesma região: só a fração reprova.
    let r2 = run(with(split("B1", 2.0, 1.3), split("B2", 2.0, 1.3)), "Juntas");
    let bad: Vec<_> = failing(&r2).iter().map(|v| v.name.clone()).collect();
    assert!(
        !bad.is_empty() && bad.iter().all(|n| n.starts_with("emendas na mesma região")),
        "{bad:?}"
    );
    // Emendas defasadas (centros a 3 m, alcance 1,3·1,3 m): aprovado, e as
    // barras espelhadas (gancho numa ponta ou na outra) têm a mesma marca.
    let r3 = run(
        with(split("B1", 1.0, 1.3), split("B2", 4.0, 1.3)),
        "Defasadas",
    );
    assert_eq!(r3.state, CheckState::Satisfies, "{:#?}", failing(&r3));
    close(
        find(&r3, "emendas na mesma região B1").demand.unwrap(),
        0.5,
        1e-12,
    );
    // Centros a 1 m, dentro do alcance de 1,3·1,3 m: mesma região.
    let r3b = run(
        with(split("B1", 2.0, 1.3), split("B2", 3.0, 1.3)),
        "Próximas",
    );
    let near = find(&r3b, "emendas na mesma região B1");
    close(near.demand.unwrap(), 1.0, 1e-12);
    assert_eq!(near.state, CheckState::DoesNotSatisfy);
    // Barras espelhadas (mesmo comprimento, gancho numa ponta ou na
    // outra) levam a mesma marca.
    let mirrored = with(split("B1", 5.35, 1.3), split("B2", 5.35, 1.3));
    let r3c = run(mirrored, "Espelhadas");
    let marks = &report(&r3c).marks;
    assert_eq!((marks[0].quantity, marks.len()), (4, 2), "{marks:?}");
    close(marks[0].cut_length_m, 6.65 + 0.2, 1e-12);
    // Negativo começando em 5,1 m: entre 5,1 e 5,1 + lb a barra ainda não
    // desenvolve a força toda, e a seção perto do apoio reprova por isso.
    let mut late = base_bars();
    late[2] = bar("U1", 0.025, 5.1, 9.0, [0.0, 0.0]);
    late[3] = bar("U2", 0.025, 5.1, 9.0, [0.0, 0.0]);
    let r3d = run(late, "Tardio");
    let g = report(&r3d).governing.clone().unwrap();
    assert!(g.utilisation > 1.0, "{g:?}");
    assert!(
        g.position_m > 5.1 && g.position_m < 5.1 + lb(0.025),
        "{g:?}"
    );
    // Bitolas diferentes na mesma posição: φ8 de 0 a 2,5 m emendados
    // (1,5 m ≥ 1,5·lb(20)) a φ20 a partir de 1 m, nas duas posições. Até
    // 2,5 m a seção tem só 2φ8 (na emenda, a menor bitola), sem barra em
    // cima: reprova, com a resistência de 2φ8 a d = 0,45 m.
    let mut mixed = base_bars();
    mixed.splice(
        0..2,
        [
            bar("B1", 0.008, 0.0, 2.5, [0.0, 0.0]),
            bar("B1", 0.02, 1.0, 2.0 * L, [0.0, 0.2]),
            bar("B2", 0.008, 0.0, 2.5, [0.0, 0.0]),
            bar("B2", 0.02, 1.0, 2.0 * L, [0.0, 0.2]),
        ],
    );
    let r4 = run(mixed, "Mista");
    let thin = flexure(&r4, "vão 1");
    assert_eq!(thin.state, CheckState::DoesNotSatisfy);
    let x = thin.x_m.unwrap();
    assert!(x >= lb(0.008) - 1e-9 && x <= 2.5 + 1e-9, "{x}");
    close(
        thin.limit.unwrap(),
        hand_moment(0.2, 0.45, 0.05, 2.0 * area(0.008), 0.0),
        1e-5,
    );
    // Barra sobreposta à do fundo (centros a 0,01 m, φ20): impedimento no
    // vão 1, sem derrubar a verificação do vão 2.
    let mut crowded = base_bars();
    crowded.push(bar("X", 0.02, 1.0, 3.0, [0.0, 0.0]));
    let r5 = run(crowded, "Colisão");
    let hit = find(&r5, "espaçamento B1/X");
    close(hit.demand.unwrap(), 0.01 - 0.02, 1e-9);
    assert_eq!(
        (hit.state, hit.element.as_str()),
        (CheckState::DoesNotSatisfy, "vão 1")
    );
    assert!(
        !r5.verifications
            .iter()
            .any(|v| v.element == "vão 1" && v.name == "flexão com barras efetivas")
    );
    assert!(
        r5.verifications
            .iter()
            .any(|v| v.element == "vão 2" && v.name == "flexão com barras efetivas")
    );
    // Barra a 0,45 m cabe no vão 1 (0,5 m) e não no vão 2 (0,4 m).
    let mut high = base_bars();
    high.push(bar("T", 0.01, 5.0, 8.0, [0.0, 0.0]));
    let r6 = run(high, "Não cabe");
    let fit = find(&r6, "posição T");
    assert_eq!(
        (fit.state, fit.element.as_str()),
        (CheckState::DoesNotSatisfy, "vão 2")
    );
    assert!(
        r6.verifications
            .iter()
            .any(|v| v.name == "cobrimento T" && v.element == "vão 1")
    );
    // Gancho de 0,6 m numa viga de 0,5 m: não cabe (0,5 − 0,05 − 0,02 −
    // 0,008 m disponíveis).
    let mut long = base_bars();
    long[0] = bar("B1", 0.02, 0.0, 2.0 * L, [0.6, 0.2]);
    let r7 = run(long, "Gancho");
    let hook = find(&r7, "gancho B1");
    close(hook.limit.unwrap(), 0.5 - 0.05 - 0.02 - 0.008, 1e-12);
    assert_eq!(hook.state, CheckState::DoesNotSatisfy);
}
