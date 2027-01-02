//! PRU-049: parede de concreto sobre pilaretes, carregada no topo por um
//! pilar curto (força horizontal no plano e vertical) e por pressão normal.
//! Referência independente: equilíbrio do corpo livre acima do corte, com as
//! cargas aplicadas. Tolerâncias fixadas antes da comparação.
use super::checks::{check, concrete_input, find, one, put_rule};
use super::slabs::mesh;
use super::*;
use prumo_mechanics::verification::CheckState;

const LENGTH: f64 = 3.0;
const HEIGHT: f64 = 3.0;
const T: f64 = 0.2;
const CUT: f64 = 1.5;
/// Topo do pilar carregado.
const TOP: f64 = 5.0;
const FX: f64 = 50.0e3;
const FZ: f64 = 300.0e3;
const Q: f64 = 2.0e3;
/// Erro admitido das resultantes integradas na malha contra o equilíbrio.
const STATICS: f64 = 0.03;

struct Wall {
    surface: Uuid,
    rule: Uuid,
    concrete: Uuid,
}

/// Parede no plano xz (u = x, v = z, normal −y), janela opcional de
/// x = 0,5 a 1,0 e z = 1,0 a 2,0 atravessada pelo corte.
fn wall(host: &ProjectService, window: bool) -> Wall {
    let (material, section) = setup(host, 0.2, 0.2);
    let column = |host: &ProjectService, name: &str, x: f64, z0: f64, z1: f64| {
        let id = Uuid::new_v4();
        edit(
            host,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":name,"kind":"column","path":{"kind":"straight","start":at([x, 0.0, z0]),"end":at([x, 0.0, z1])},
            "material_id":material,"sections":[{"fraction":0,"section_id":section}],"variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":[null,null]}}}),
        );
        id
    };
    let mut supports = Vec::new();
    for (k, x) in [0.25, 1.0, 2.0, 2.75].iter().enumerate() {
        let id = column(host, &format!("A{}", k + 1), *x, -2.5, 0.0);
        let base = host
            .read()
            .unwrap()
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.position_m.as_array() == [*x, 0.0, -2.5])
            .unwrap()
            .id;
        support(host, base, [true; 6]);
        supports.push(json!({"object_id":id,"point":{"x_m":x,"y_m":0.0}}));
    }
    let top = column(host, "Pilar", LENGTH / 2.0, HEIGHT, TOP);
    supports.push(json!({"object_id":top,"point":{"x_m":LENGTH / 2.0,"y_m":HEIGHT}}));
    let openings = if window {
        json!([{"name":"Janela","outline":[{"x_m":0.5,"y_m":1.0},{"x_m":1.0,"y_m":1.0},{"x_m":1.0,"y_m":2.0},{"x_m":0.5,"y_m":2.0}]}])
    } else {
        json!([])
    };
    let surface = json!({"name":"Parede P1","role":"analytical_source","material_id":material,
        "frame":{"origin_m":[0.0,0.0,0.0],"u":[1.0,0.0,0.0],"v":[0.0,0.0,1.0]},"kind":{"kind":"panel"},
        "outline":[{"x_m":0.0,"y_m":0.0},{"x_m":LENGTH,"y_m":0.0},{"x_m":LENGTH,"y_m":HEIGHT},{"x_m":0.0,"y_m":HEIGHT}],
        "openings":openings,"thickness_m":T,"regions":[],"supports":supports,"edge_conditions":[]});
    let project = edit(
        host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let surface = project
        .objects
        .iter()
        .find(|o| o.name == "Parede P1")
        .unwrap()
        .id;
    let member = project.model.analytical_members.last().unwrap().id;
    put(
        host,
        "action",
        action(
            "Topo",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":member,"distance_m":TOP - HEIGHT,"force_n":[FX, 0.0, -FZ]}},
                {"area":{"surface_id":surface,"pressure_pa":Q,"direction":[0.0,-1.0,0.0]}}]),
        ),
    );
    let rule = put_rule(host, "ELU", "ultimate_normal", 1.0, &[], None);
    let concrete = put(host, "concrete", concrete_input(30.0e6));
    Wall {
        surface,
        rule,
        concrete,
    }
}

fn input(w: &Wall, bars: Value) -> Value {
    json!({"concrete_id":w.concrete,"rule_id":w.rule,"surface_id":w.surface,
        "cuts":[{"name":"meia altura","start_m":[0.0, CUT],"end_m":[LENGTH, CUT],"bars":bars,
            "horizontal_steel_ratio":0.0025,"horizontal_diameter_m":0.008,"effective_height_m":c(HEIGHT)}],
        "slenderness_limit":c(90.0),"local_second_order_limit":c(60.0),"cast_in_place_system":false,"shear_concrete_pa":c(0.5e6),
        "shear_length_factor":c(0.8),"strut_factor":c(0.5),"edge_stress_factor":c(0.2),"minimum_eccentricity_m":c(0.01),"maximum_bar_spacing_m":c(0.3)})
}

/// Barras de 12 mm a cada 0,25 m nas duas faces, fora da janela.
fn bars(window: bool) -> Value {
    let mut out = Vec::new();
    let mut x = 0.125;
    while x < LENGTH {
        if !(window && x > 0.5 && x < 1.0) {
            for z in [-0.06, 0.06] {
                out.push(json!({"position_m":x,"offset_m":z,"diameter_m":0.012}));
            }
        }
        x += 0.25;
    }
    json!(out)
}

fn detail(r: &CheckResult) -> &WallDetail {
    match &r.detail {
        Some(CheckDetail::Wall(d)) => d,
        other => panic!("{other:?} {:#?}", r.verifications),
    }
}

#[test]
fn wall_cut_resultants_match_the_free_body_above_the_cut() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let w = wall(&host, false);
    let id = check(&host, "Parede", "wall", input(&w, bars(false)));
    let arm = TOP - CUT;
    // Pressão na direção −y = normal da parede (u × v): a face −z (−n) fica
    // tracionada na base do balanço, momento negativo.
    let out_of_plane = -Q * LENGTH * (HEIGHT - CUT).powi(2) / 2.0;
    // O nível 0 (malha de 0,5 m) só é registrado.
    for level in 0..3 {
        let r = one(&host, mesh(level), id);
        let d = detail(&r);
        let k = &d.cuts[0];
        let s = &k.resultants[0];
        eprintln!("nível {level}: {s:?}");
        if level == 0 {
            continue;
        }
        assert!((k.length_m - LENGTH).abs() < 1e-9);
        assert!((k.centre_m - LENGTH / 2.0).abs() < 1e-9);
        close(s.axial_n, -FZ, STATICS);
        close(s.shear_n.abs(), FX, STATICS);
        // Corpo livre acima do corte: Fx a `arm` acima comprime o lado final.
        close(s.in_plane_nm, -FX * arm, STATICS);
        close(s.out_of_plane_nm, out_of_plane, STATICS);
        close(
            s.out_of_plane_shear_n.abs(),
            Q * LENGTH * (HEIGHT - CUT),
            STATICS,
        );
    }
    let r = one(&host, mesh(1), id);
    assert_eq!(r.state, CheckState::Satisfies, "{:#?}", r.verifications);
    let d = detail(&r);
    let fcd = d.basis.strengths.design_pa;
    let fyd = d.basis.steel_design_pa;
    // Resistências à mão com o comprimento do concreto no corte.
    let lever = 0.8 * LENGTH;
    let shear = find(&r, "cortante no plano meia altura");
    close(
        shear.limit.unwrap(),
        (0.5e6 + 0.0025 * fyd) * T * lever,
        1e-12,
    );
    let strut = find(&r, "biela no plano meia altura");
    close(strut.limit.unwrap(), 0.5 * fcd * T * lever, 1e-12);
    let across = find(&r, "cortante fora do plano meia altura");
    close(across.limit.unwrap(), 0.5e6 * T * LENGTH, 1e-12);
    close(across.demand.unwrap(), Q * LENGTH * (HEIGHT - CUT), STATICS);
    let slender = find(&r, "esbeltez meia altura");
    close(slender.demand.unwrap(), HEIGHT * 12.0_f64.sqrt() / T, 1e-12);
    // Tensão de borda: N/A + |M|·(L/2)/I com os valores do corte.
    let s = &d.cuts[0].resultants[0];
    let edge = find(&r, "região de borda meia altura");
    let expected = -s.axial_n / (LENGTH * T)
        + s.in_plane_nm.abs() * (LENGTH / 2.0) / (T * LENGTH.powi(3) / 12.0);
    close(edge.demand.unwrap(), expected, 1e-9);
    let first = find(&r, "flexocompressão meia altura").utilisation.unwrap();
    assert!(first > 0.0 && first < 1.0);

    // Excentricidade mínima maior que a do momento calculado: 0,05·300 kN =
    // 15 kN·m contra 6,75 kN·m, no sentido do calculado.
    let mut bigger = input(&w, bars(false));
    bigger["minimum_eccentricity_m"] = c(0.05);
    let id2 = check(&host, "Parede e mínima", "wall", bigger);
    let r2 = one(&host, mesh(1), id2);
    let s2 = &detail(&r2).cuts[0].resultants[0];
    close(s2.out_of_plane_nm, -0.05 * -s2.axial_n, 1e-12);
    assert!(
        find(&r2, "flexocompressão meia altura")
            .utilisation
            .unwrap()
            > first
    );

    // Menos barras: a utilização cresce.
    let few = json!([{"position_m":0.125,"offset_m":0.0,"diameter_m":0.012},{"position_m":2.875,"offset_m":0.0,"diameter_m":0.012}]);
    let id3 = check(&host, "Parede pouca", "wall", input(&w, few));
    let r3 = one(&host, mesh(1), id3);
    assert!(
        find(&r3, "flexocompressão meia altura")
            .utilisation
            .unwrap()
            > first
    );

    // Esbeltez acima do limite da segunda ordem local: fora do domínio.
    let mut slender = input(&w, bars(false));
    slender["local_second_order_limit"] = c(35.0);
    let id4 = check(&host, "Parede esbelta", "wall", slender);
    let r4 = one(&host, mesh(1), id4);
    assert_eq!(r4.state, CheckState::OutOfDomain);
    assert_eq!(
        find(&r4, "segunda ordem local meia altura").state,
        CheckState::OutOfDomain
    );

    // Tensão de borda acima do limite: elemento de contorno não verificado.
    let mut edge = input(&w, bars(false));
    edge["edge_stress_factor"] = c(0.02);
    let id5 = check(&host, "Parede borda", "wall", edge);
    let r5 = one(&host, mesh(1), id5);
    assert_eq!(
        find(&r5, "região de borda meia altura").state,
        CheckState::IncompleteData
    );

    // Armadura: cobrimento, espaçamento e sobreposição.
    let mut shifted: Vec<Value> = bars(false).as_array().unwrap().clone();
    shifted[0]["offset_m"] = json!(0.09);
    let id7 = check(
        &host,
        "Parede cobrimento",
        "wall",
        input(&w, json!(shifted)),
    );
    let r7 = one(&host, mesh(1), id7);
    let cover = find(&r7, "cobrimento meia altura");
    assert_eq!(cover.state, CheckState::DoesNotSatisfy);
    // Por fora das verticais fica a horizontal de 8 mm.
    close(cover.demand.unwrap(), T / 2.0 - 0.09 - 0.006 - 0.008, 1e-12);
    assert_eq!(
        find(&r, "cobrimento meia altura").state,
        CheckState::Satisfies
    );
    // Sem as barras em x = 1,375 m: vão de 0,5 m nas duas faces.
    let gap: Vec<Value> = bars(false)
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| (b["position_m"].as_f64().unwrap() - 1.375).abs() > 1e-9)
        .cloned()
        .collect();
    let id8 = check(&host, "Parede vão", "wall", input(&w, json!(gap)));
    let r8 = one(&host, mesh(1), id8);
    let spacing = find(&r8, "espaçamento das barras meia altura face +z");
    assert_eq!(spacing.state, CheckState::DoesNotSatisfy);
    close(spacing.demand.unwrap(), 0.5, 1e-9);
    close(
        find(&r, "espaçamento das barras meia altura face -z")
            .demand
            .unwrap(),
        0.25,
        1e-9,
    );
    // Sem as barras junto à borda inicial: a primeira fica a 0,375 m da
    // borda, o que vale um vão de 0,75 m.
    let edge_gap: Vec<Value> = bars(false)
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| (b["position_m"].as_f64().unwrap() - 0.125).abs() > 1e-9)
        .cloned()
        .collect();
    let id10 = check(
        &host,
        "Parede borda sem barra",
        "wall",
        input(&w, json!(edge_gap)),
    );
    let r10 = one(&host, mesh(1), id10);
    close(
        find(&r10, "espaçamento das barras meia altura face -z")
            .demand
            .unwrap(),
        0.75,
        1e-9,
    );
    let mut twice: Vec<Value> = bars(false).as_array().unwrap().clone();
    let copy = twice[0].clone();
    twice.push(copy);
    let id9 = check(&host, "Parede sobreposta", "wall", input(&w, json!(twice)));
    assert_eq!(one(&host, mesh(1), id9).state, CheckState::IncompleteData);

    // Sistema de paredes moldadas no local: não substituído.
    let mut system = input(&w, bars(false));
    system["cast_in_place_system"] = json!(true);
    let id6 = check(&host, "Parede sistema", "wall", system);
    assert_eq!(one(&host, mesh(1), id6).state, CheckState::OutOfDomain);
}

#[test]
fn window_cut_uses_the_solid_length_and_its_centre() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let w = wall(&host, true);
    let id = check(&host, "Parede", "wall", input(&w, bars(true)));
    // Concreto em [0; 0,5] e [1; 3]: centro (0,5·0,25 + 2·2)/2,5 = 1,65.
    let centre = (0.5 * 0.25 + 2.0 * 2.0) / 2.5;
    let r = one(&host, mesh(1), id);
    let d = detail(&r);
    let k = &d.cuts[0];
    assert_eq!(k.solid_m.len(), 2);
    assert!((k.centre_m - centre).abs() < 1e-9, "{}", k.centre_m);
    let s = &k.resultants[0];
    // Fz no meio (1,5) fica a 0,15 m antes do centro e soma
    // (1,5 − 1,65)·(−Fz)·(−1) ao momento do corpo livre.
    let expected = -FX * (TOP - CUT) + (centre - LENGTH / 2.0) * FZ;
    close(s.axial_n, -FZ, STATICS);
    close(s.in_plane_nm, expected, STATICS);
    let shear = find(&r, "cortante no plano meia altura");
    close(
        shear.limit.unwrap(),
        (0.5e6 + 0.0025 * d.basis.steel_design_pa) * T * 0.8 * 2.5,
        1e-12,
    );
    // Seção montada à mão em coordenadas físicas (y = s, z na normal):
    // pelo corpo livre, Fx no topo comprime o lado final do corte, ou seja
    // Mz > 0 na convenção ε = ε₀ + κy·z − κz·y. Seção assimétrica em y: o
    // sinal trocado daria outra utilização.
    let spec: prumo_domain::checks::ConcreteInput =
        serde_json::from_value(concrete_input(30.0e6)).unwrap();
    let skin = 1.0e-6 * T;
    let geometry = prumo_mechanics::concrete::SectionGeometry {
        outline_m: vec![
            [0.0, -T / 2.0],
            [LENGTH, -T / 2.0],
            [LENGTH, T / 2.0],
            [0.0, T / 2.0],
        ],
        openings_m: vec![vec![
            [0.5, -T / 2.0 + skin],
            [1.0, -T / 2.0 + skin],
            [1.0, T / 2.0 - skin],
            [0.5, T / 2.0 - skin],
        ]],
        bars: bars(true)
            .as_array()
            .unwrap()
            .iter()
            .map(|b| prumo_mechanics::concrete::Bar {
                y_m: b["position_m"].as_f64().unwrap(),
                z_m: b["offset_m"].as_f64().unwrap(),
                diameter_m: 0.012,
            })
            .collect(),
        deduct_bar_area: false,
    };
    let section =
        prumo_mechanics::concrete::Section::new(geometry, &spec.concrete, &spec.steel).unwrap();
    assert!(s.in_plane_nm < 0.0);
    let hand = section
        .capacity(prumo_mechanics::concrete::Forces {
            n: s.axial_n,
            my: s.out_of_plane_nm,
            mz: s.in_plane_nm.abs(),
        })
        .unwrap();
    close(s.utilisation, hand.utilisation, 1e-9);
    // Barra dentro da janela: recusada pela seção de concreto.
    let inside = json!([{"position_m":0.75,"offset_m":0.0,"diameter_m":0.012}]);
    let id2 = check(&host, "Parede barra na janela", "wall", input(&w, inside));
    let r2 = one(&host, mesh(1), id2);
    assert_eq!(r2.state, CheckState::IncompleteData);
    assert!(
        r2.verifications[0]
            .note
            .as_deref()
            .unwrap_or("")
            .contains("barra fora do concreto"),
        "{:?}",
        r2.verifications
    );
    // Corte que para no meio da parede: dados incompletos.
    let within: Vec<Value> = bars(true)
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["position_m"].as_f64().unwrap() < 2.4)
        .cloned()
        .collect();
    let mut partial = input(&w, json!(within));
    partial["cuts"][0]["end_m"] = json!([2.5, CUT]);
    let id3 = check(&host, "Parede corte parcial", "wall", partial);
    assert_eq!(one(&host, mesh(1), id3).state, CheckState::IncompleteData);
    // Corte vertical (ao longo de v): fora do domínio.
    let mut vertical = input(&w, bars(true));
    vertical["cuts"][0]["start_m"] = json!([2.0, 0.0]);
    vertical["cuts"][0]["end_m"] = json!([2.0, HEIGHT]);
    let id4 = check(&host, "Parede corte vertical", "wall", vertical);
    assert_eq!(one(&host, mesh(1), id4).state, CheckState::OutOfDomain);
}
