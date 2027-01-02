//! PRU-030 a PRU-035 no produto: bases de cálculo gravadas no projeto,
//! tradução, `prumo-solver-worker`, conferência do cliente, registro e
//! invalidação. Referências à mão, tolerâncias fixadas antes da comparação.
//! Os coeficientes são fictícios: nenhum vem de norma.
use prumo_app::design::*;
use prumo_app::{AccessScope, AppError, LinearAnalysisOptions, ProjectGrant, ProjectService};
use prumo_domain::Project;
use prumo_domain::model::ModelEdit;
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

const TOL: f64 = 1.0e-6;
const E: f64 = 30.0e9;
const RHO: f64 = 2_500.0;
const G: f64 = 9.80665;

fn service(directory: &tempfile::TempDir) -> ProjectService {
    let host = ProjectService::open_scoped(
        directory.path().join("bases.prumo"),
        ProjectGrant {
            project_id: None,
            scopes: vec![
                AccessScope::Read,
                AccessScope::Model,
                AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "teste",
    )
    .unwrap()
    .with_solver_worker(env!("CARGO_BIN_EXE_prumo-solver-worker"));
    host.create("Bases de cálculo", prumo_domain::LengthUnit::Metre)
        .unwrap();
    host
}

fn try_edit(host: &ProjectService, value: Value) -> Result<Project, AppError> {
    let revision = host.read().unwrap().revision;
    host.edit_model(
        revision,
        serde_json::from_value::<ModelEdit>(value).unwrap(),
    )
}

fn edit(host: &ProjectService, value: Value) -> Project {
    try_edit(host, value).unwrap()
}

fn basis(host: &ProjectService, command: Value) -> Result<Project, AppError> {
    try_edit(host, json!({"edit":"edit_design_basis","command":command}))
}

fn put(host: &ProjectService, kind: &str, value: Value) -> Uuid {
    let id = Uuid::new_v4();
    let mut command = json!({"operation":format!("put_{kind}"),"id":id});
    let field = kind.trim_start_matches("stage_");
    command[field] = value;
    basis(host, command).unwrap();
    id
}

fn c(value: f64) -> Value {
    json!({"value":value,"reference":{"norm":"Norma fictícia","edition":"ensaio","item":"tabela do teste","condition":"só neste teste","informed_by":"teste"}})
}

fn origin() -> Value {
    json!({"source":"Ensaio","justification":"Valor do teste."})
}

fn setup(host: &ProjectService, width: f64, height: f64) -> (Uuid, Uuid) {
    let project = edit(
        host,
        json!({"edit":"add_material","material":{"name":"Concreto","family":"concrete",
        "elastic_modulus":{"value":E / 1.0e9,"unit":"gigapascal"},"density":{"value":RHO,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    let section = Uuid::new_v4();
    edit(
        host,
        json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":"Seção",
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1","revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,"payload":{"kind":"section","shape":{"kind":"rectangle","width_m":width,"height_m":height}}}}),
    );
    (project.model.materials[0].id, section)
}

fn at(p: [f64; 3]) -> Value {
    json!({"point":"coordinates","position":{"values":p,"unit":"metre"}})
}

/// Devolve (barra, nó inicial, nó final).
fn member(
    host: &ProjectService,
    kind: &str,
    (material, section): (Uuid, Uuid),
    start: Value,
    end: Value,
) -> (Uuid, Uuid, Uuid) {
    let connect = |p: &Value| (p["point"] == "node").then(|| p["node_id"].clone());
    let connections = json!([connect(&start), connect(&end)]);
    let project = edit(
        host,
        json!({"edit":"edit_framing","command":{"operation":"put_member","id":Uuid::new_v4(),"input":{
        "name":"Barra","kind":kind,"path":{"kind":"straight","start":start,"end":end},
        "material_id":material,"sections":[{"fraction":0,"section_id":section}],"variation":"constant","alignment":"centroid",
        "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":connections}}}),
    );
    let m = project.model.analytical_members.last().unwrap();
    (m.id, m.start_node_id, m.end_node_id)
}

fn support(host: &ProjectService, node: Uuid, fixed: [bool; 6]) -> Uuid {
    let id = Uuid::new_v4();
    let conditions: Vec<Value> = fixed
        .iter()
        .map(|f| json!({"kind":if *f { "fixed" } else { "free" }}))
        .collect();
    edit(
        host,
        json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":id,"support":{
        "name":format!("Apoio {id}"),"node_id":node,"frame":{"kind":"engineering"},
        "conditions":conditions,"template":"custom","justification":"Apoio de ensaio."}}}),
    );
    id
}

struct Beam {
    members: [Uuid; 2],
    supports: [Uuid; 3],
    middle: Uuid,
}

const SPAN: f64 = 8.0;
const INERTIA: f64 = 0.2 * 0.5 * 0.5 * 0.5 / 12.0;

/// Viga de 0,2 × 0,5 m com nó central; `middle` diz se o apoio central existe.
fn beam(host: &ProjectService, middle: bool) -> Beam {
    let ids = setup(host, 0.2, 0.5);
    let half = SPAN / 2.0;
    let (m1, a, m) = member(host, "beam", ids, at([0.0; 3]), at([half, 0.0, 0.0]));
    let (m2, _, b) = member(
        host,
        "beam",
        ids,
        json!({"point":"node","node_id":m}),
        at([SPAN, 0.0, 0.0]),
    );
    let sa = support(host, a, [true, true, true, true, false, false]);
    let sb = support(host, b, [false, true, true, false, false, false]);
    let sm = if middle {
        support(host, m, [false, true, true, false, false, false])
    } else {
        Uuid::nil()
    };
    Beam {
        members: [m1, m2],
        supports: [sa, sb, sm],
        middle: m,
    }
}

fn line(member: Uuid, q: f64) -> Value {
    json!({"member_line":{"member_id":member,"start_m":0.0,"end_m":SPAN / 2.0,"start_n_per_m":[0,0,q],"end_n_per_m":[0,0,q]}})
}

fn action(name: &str, category: &str, variability: &str, loads: Value) -> Value {
    json!({"name":name,"category":category,"variability":variability,
        "duration":if variability == "permanent" { "permanent" } else { "short" },
        "origin":origin(),"status":{"confirmed":{"responsible":"Eng. Ensaio"}},"loads":loads})
}

fn rule(name: &str) -> Value {
    let variable = |category: &str, lead: f64, psi: f64| json!({"category":category,"leading":[c(lead)],"companion":[c(lead), c(psi)]});
    json!({"name":name,"kind":"ultimate_normal","permanent_grouping":"together",
        "permanent":[{"category":"permanent_finish","unfavourable":c(1.3),"favourable":c(0.9)},{"category":"self_weight","unfavourable":c(1.25),"favourable":c(1.0)}],
        "variable":[variable("occupancy", 1.5, 0.7), variable("wind", 1.6, 0.5), variable("liquid", 1.2, 0.8), variable("temperature", 1.2, 0.6), variable("settlement", 1.2, 1.0)]})
}

/// Barras de esbeltez 7,5 a 8: a referência à mão também ignora o cortante.
fn slender() -> LinearAnalysisOptions {
    LinearAnalysisOptions {
        formulation_justification: Some("Referência sem deformação por cortante.".into()),
        ..Default::default()
    }
}

fn design(host: &ProjectService, request: DesignRequest) -> DesignReport {
    let revision = host.read().unwrap().revision;
    host.run_design(revision, request, &AtomicBool::new(false))
        .unwrap()
}

fn combine(host: &ProjectService, enumeration: Enumeration) -> DesignReport {
    design(
        host,
        DesignRequest::Combinations(CombinationOptions {
            base: slender(),
            rule_ids: vec![],
            enumeration,
        }),
    )
}

fn combinations(report: &DesignReport) -> &CombinationOutcome {
    match report.outcome.as_ref() {
        Some(DesignOutcome::Combinations(o)) => o,
        other => panic!("{other:?} {:#?}", report.issues),
    }
}

fn codes(report: &DesignReport) -> Vec<&str> {
    assert!(
        report.outcome.is_none() && report.result_sha256.is_none(),
        "{:?}",
        report.status
    );
    report.issues.iter().map(|i| i.code.as_str()).collect()
}

fn close(a: f64, b: f64, tolerance: f64) {
    assert!((a - b).abs() <= tolerance * b.abs(), "{a} != {b}");
}

const MY: usize = 4;

/// Viga isostática com permanente, uso e vento que levanta: os momentos no
/// meio são q·L²/8 vezes as combinações feitas à mão.
#[test]
fn combinations_match_hand_values_and_keep_concurrent_forces() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, false);
    let on = |q: f64| json!([line(b.members[0], q), line(b.members[1], q)]);
    put(
        &host,
        "action",
        action("Revestimento", "permanent_finish", "permanent", on(-10.0e3)),
    );
    put(
        &host,
        "action",
        action("Uso", "occupancy", "variable", on(-5.0e3)),
    );
    let wind = put(
        &host,
        "action",
        action("Sucção", "wind", "variable", on(8.0e3)),
    );
    let rule_id = put(&host, "rule", rule("última"));
    let full = combine(&host, Enumeration::Full);
    assert_eq!(full.status, "solved");
    assert!(!full.engineering_release && full.record_id.is_some());
    let o = combinations(&full);
    let r = &o.rules[0];
    assert_eq!(r.combinations.len(), 10);
    let k = SPAN * SPAN / 8.0;
    let m1 = r
        .members
        .iter()
        .find(|m| m.member == b.members[0].to_string())
        .unwrap();
    // My > 0 traciona a fibra +z: carga para baixo dá My negativo no meio.
    let sag = -k * (1.3 * 10.0e3 + 1.5 * 5.0e3);
    let hog = -k * (0.9 * 10.0e3 - 1.6 * 8.0e3);
    close(m1.minimum[MY].value, sag, TOL);
    close(m1.maximum[MY].value, hog, TOL);
    close(m1.minimum[MY].x_m, SPAN / 2.0, TOL);
    // Concomitantes: na seção central o cortante é nulo na mesma combinação,
    // e não o máximo da barra.
    assert_eq!(m1.minimum[MY].concurrent[MY], m1.minimum[MY].value);
    assert!(m1.minimum[MY].concurrent[2].abs() < 1e-6 * sag.abs());
    let governing = r
        .combinations
        .iter()
        .position(|c| c.id == m1.minimum[MY].combination)
        .unwrap();
    assert_eq!(r.expressions[governing], "1.3·Revestimento + 1.5·Uso");
    let reaction = &r.reactions[0];
    close(
        reaction.maximum[2].value,
        SPAN / 2.0 * (13.0e3 + 7.5e3),
        TOL,
    );
    close(
        reaction.minimum[2].value,
        SPAN / 2.0 * (9.0e3 - 12.8e3),
        TOL,
    );
    let middle = r
        .displacements
        .iter()
        .find(|d| d.node == b.middle.to_string())
        .unwrap();
    // Flecha com a deformação por cortante excluída (Euler-Bernoulli).
    close(
        middle.minimum[2].value,
        -5.0 * 20.5e3 * SPAN.powi(4) / (384.0 * E * INERTIA),
        TOL,
    );
    // Todos os coeficientes voltam com a referência.
    assert_eq!(
        r.rule.variable[0].companion[1].reference.item,
        "tabela do teste"
    );
    assert_eq!(o.load_balance.as_ref().unwrap().status, "closed");

    // A busca otimizada acha os mesmos extremos com menos combinações.
    let optimised = combine(&host, Enumeration::Optimised);
    let s = &combinations(&optimised).rules[0];
    assert!(s.combinations.len() < r.combinations.len());
    for (x, y) in r.members.iter().zip(&s.members) {
        for i in 0..6 {
            for (p, q) in [
                (&x.maximum[i], &y.maximum[i]),
                (&x.minimum[i], &y.minimum[i]),
            ] {
                assert!(
                    (p.value - q.value).abs() <= 1e-9 * sag.abs(),
                    "{} {i}",
                    x.member
                );
            }
        }
    }
    // A mesma entrada reproduz a mesma lista.
    let again = combine(&host, Enumeration::Full);
    assert_eq!(combinations(&again).rules[0].list_sha256, r.list_sha256);
    assert!(
        host.last_design(DesignKind::Combinations)
            .unwrap()
            .unwrap()
            .current
    );

    // Segunda ordem: cada combinação resolvida como caso próprio.
    let mut base = slender();
    base.second_order = Some(serde_json::from_value(json!({"formulation":"p_delta"})).unwrap());
    let second = design(
        &host,
        DesignRequest::Combinations(CombinationOptions {
            base: base.clone(),
            rule_ids: vec![rule_id],
            enumeration: Enumeration::Full,
        }),
    );
    let o2 = combinations(&second);
    assert!(
        !o2.superposition && o2.action_result.is_none() && o2.nonlinear_results_sha256.len() == 1
    );
    let m2 = o2.rules[0]
        .members
        .iter()
        .find(|m| m.member == b.members[0].to_string())
        .unwrap();
    // Sem força normal a segunda ordem coincide com a primeira.
    close(m2.minimum[MY].value, sag, TOL);
    let refused = design(
        &host,
        DesignRequest::Combinations(CombinationOptions {
            base,
            rule_ids: vec![],
            enumeration: Enumeration::Optimised,
        }),
    );
    assert_eq!(codes(&refused), ["nonlinear_requires_full_enumeration"]);

    // Mudar uma ação torna o resultado obsoleto.
    let mut changed = action("Sucção", "wind", "variable", on(9.0e3));
    changed["duration"] = json!("instantaneous");
    basis(
        &host,
        json!({"operation":"put_action","id":wind,"action":changed}),
    )
    .unwrap();
    assert!(
        !host
            .last_design(DesignKind::Combinations)
            .unwrap()
            .unwrap()
            .current
    );
}

/// Dois vãos com carga alternada e reservatório cheio ou meio cheio.
#[test]
fn alternate_loading_and_exclusive_liquid_levels_match_hand_values() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, true);
    put(
        &host,
        "action",
        action(
            "Uso vão 1",
            "occupancy",
            "variable",
            json!([line(b.members[0], -6.0e3)]),
        ),
    );
    put(
        &host,
        "action",
        action(
            "Uso vão 2",
            "occupancy",
            "variable",
            json!([line(b.members[1], -6.0e3)]),
        ),
    );
    let full = put(
        &host,
        "action",
        action(
            "Cheio",
            "liquid",
            "variable",
            json!([line(b.members[0], -4.0e3)]),
        ),
    );
    let half = put(
        &host,
        "action",
        action(
            "Meio",
            "liquid",
            "variable",
            json!([line(b.members[0], -2.0e3)]),
        ),
    );
    put(
        &host,
        "group",
        json!({"name":"Nível da água","kind":"exclusive","action_ids":[full, half]}),
    );
    // Regra só de uso e água, com coeficiente 1 e sem redução.
    let one = |category: &str| json!({"category":category,"leading":[c(1.0)],"companion":[c(1.0)]});
    put(
        &host,
        "rule",
        json!({"name":"soma","kind":"service_rare","permanent_grouping":"together","permanent":[],"variable":[one("occupancy"), one("liquid")]}),
    );
    let report = combine(&host, Enumeration::Full);
    let r = &combinations(&report).rules[0];
    let l = SPAN / 2.0;
    let m1 = r
        .members
        .iter()
        .find(|m| m.member == b.members[0].to_string())
        .unwrap();
    // Apoio central: uso nos dois vãos (qL²/8) e água cheia num só (qL²/16).
    close(
        m1.maximum[MY].value,
        6.0e3 * l * l / 8.0 + 4.0e3 * l * l / 16.0,
        TOL,
    );
    // Vão 1 carregado sozinho com 10 kN/m: momento no meio 3qL²/32.
    let middle = combinations(&report).action_result.as_ref().unwrap();
    let station = |case: usize| {
        -middle.cases[case]
            .members
            .iter()
            .find(|m| m.member == b.members[0].to_string())
            .unwrap()
            .stations[5]
            .my_nm
    };
    close(station(0), 3.0 * 6.0e3 * l * l / 32.0, TOL);
    close(station(1), -6.0e3 * l * l / 32.0, TOL);
    // O extremo positivo do vão não usa a carga do outro.
    let governing = &m1.minimum[MY].combination;
    let used = r.combinations.iter().find(|c| c.id == *governing).unwrap();
    assert_eq!(used.terms.len(), 2);
    for combination in &r.combinations {
        let has = |id: Uuid| combination.terms.iter().any(|t| t.action == id.to_string());
        assert!(!(has(full) && has(half)));
    }
}

/// Temperatura e recalque conhecidos, peso próprio automático e força
/// concentrada em posição intermediária.
#[test]
fn temperature_settlement_self_weight_and_point_load_match_hand_values() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, true);
    // Sem coeficiente de dilatação o motor recusa; gradiente vem por deformação.
    let curvature = 1.0e-4;
    let strain: Vec<Value> = b.members.iter().map(|m| json!({"member_strain":{"member_id":m,"axial_strain":0.0,"curvature_y_per_m":curvature,"curvature_z_per_m":0.0}})).collect();
    put(
        &host,
        "action",
        action("Gradiente", "temperature", "variable", json!(strain)),
    );
    put(
        &host,
        "action",
        action(
            "Recalque",
            "settlement",
            "variable",
            json!([{"settlement":{"support_id":b.supports[2],"dof":"uz","value":-0.01}}]),
        ),
    );
    put(
        &host,
        "action",
        action(
            "Peso",
            "self_weight",
            "permanent",
            json!([{"self_weight":{}}]),
        ),
    );
    put(
        &host,
        "action",
        action(
            "Máquina",
            "occupancy",
            "variable",
            json!([{"member_point":{"member_id":b.members[0],"distance_m":1.0,"force_n":[0,0,-12.0e3]}}]),
        ),
    );
    put(&host, "rule", rule("última"));
    let report = combine(&host, Enumeration::Full);
    let o = combinations(&report);
    let result = o.action_result.as_ref().unwrap();
    let support = |case: usize| {
        result.cases[case]
            .members
            .iter()
            .find(|m| m.member == b.members[0].to_string())
            .unwrap()
            .stations
            .last()
            .unwrap()
            .my_nm
    };
    let (l, ei) = (SPAN / 2.0, E * INERTIA);
    // Curvatura κ impedida pelo apoio central: |M| = 1,5·EI·κ.
    close(support(0).abs(), 1.5 * ei * curvature, TOL);
    // Recalque δ: |M| = 3·EI·δ/l², traciona embaixo (My < 0).
    close(support(1), -3.0 * ei * 0.01 / (l * l), TOL);
    let q = RHO * G * 0.2 * 0.5;
    close(support(2), q * l * l / 8.0, TOL);
    // P em a = 1 m do vão 1: M_apoio = P·a·(l² − a²)/(4·l²).
    close(
        support(3),
        12.0e3 * 1.0 * (l * l - 1.0) / (4.0 * l * l),
        TOL,
    );
    close(o.actions[2].force_n[2], -q * SPAN, TOL);
    assert_eq!(o.actions[1].solver_loads, 1);
}

/// Cada motivo de bloqueio, com o seu código, e o caminho para resolvê-lo.
#[test]
fn incomplete_or_contradictory_actions_block_the_analysis() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, false);
    put(&host, "rule", rule("última"));
    assert_eq!(
        codes(&combine(&host, Enumeration::Full)),
        ["combination_actions"]
    );
    let mut suggested = action(
        "Uso",
        "occupancy",
        "variable",
        json!([line(b.members[0], -1.0e3)]),
    );
    suggested["status"] = json!({"suggested":{}});
    let live = put(&host, "action", suggested.clone());
    assert_eq!(
        codes(&combine(&host, Enumeration::Full)),
        ["action_not_confirmed"]
    );
    // Confirmar sem dizer quem não é confirmar.
    suggested["status"] = json!({"confirmed":{"responsible":" "}});
    assert!(
        basis(
            &host,
            json!({"operation":"put_action","id":live,"action":suggested})
        )
        .is_err()
    );
    suggested["status"] = json!({"confirmed":{"responsible":"Eng. Ensaio"}});
    basis(
        &host,
        json!({"operation":"put_action","id":live,"action":suggested}),
    )
    .unwrap();
    combinations(&combine(&host, Enumeration::Full));

    let empty = put(
        &host,
        "action",
        action("Vazia", "occupancy", "variable", json!([])),
    );
    assert_eq!(
        codes(&combine(&host, Enumeration::Full)),
        ["action_without_loads"]
    );
    basis(&host, json!({"operation":"remove","id":empty})).unwrap();

    let automatic = put(
        &host,
        "action",
        action(
            "Peso",
            "self_weight",
            "permanent",
            json!([{"self_weight":{}}]),
        ),
    );
    put(
        &host,
        "action",
        action(
            "Peso à mão",
            "self_weight",
            "permanent",
            json!([line(b.members[1], -500.0)]),
        ),
    );
    assert_eq!(
        codes(&combine(&host, Enumeration::Full)),
        ["self_weight_manual_and_automatic"]
    );
    let responsible =
        json!({"responsible":"Eng. Ensaio","justification":"A parcela manual cobre só a mísula."});
    basis(&host, json!({"operation":"set_scope","scope":{"required":["wind"],"manual_self_weight":responsible}})).unwrap();
    assert_eq!(
        codes(&combine(&host, Enumeration::Full)),
        ["required_action_missing"]
    );
    basis(&host, json!({"operation":"set_scope","scope":{"required":["occupancy"],"manual_self_weight":responsible}})).unwrap();
    combinations(&combine(&host, Enumeration::Full));

    // Ação nodal do modelo fora das bases não some em silêncio.
    let project = edit(
        &host,
        json!({"edit":"add_nodal_action","action":{"name":"Equipamento","application_node_id":b.middle,
        "force":{"values":[0,0,-1.0],"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},"frame":{"kind":"engineering"}}}),
    );
    let nodal = project.model.actions[0].id;
    assert_eq!(
        codes(&combine(&host, Enumeration::Full)),
        ["nodal_action_unassigned"]
    );
    let equipment = put(
        &host,
        "action",
        action(
            "Equipamento",
            "occupancy",
            "variable",
            json!([{"nodal_action":{"action_id":nodal}}]),
        ),
    );
    let report = combine(&host, Enumeration::Full);
    let summary = combinations(&report)
        .actions
        .iter()
        .find(|a| a.action_id == equipment)
        .unwrap();
    close(summary.force_n[2], -1.0e3, TOL);

    // Incompatibilidades recusadas já no cadastro.
    for wrong in [
        action("x", "wind", "permanent", json!([])),
        action("x", "occupancy", "variable", json!([{"self_weight":{}}])),
        action(
            "x",
            "settlement",
            "variable",
            json!([line(b.members[0], 1.0)]),
        ),
        action(
            "x",
            "occupancy",
            "variable",
            json!([line(Uuid::new_v4(), 1.0)]),
        ),
        json!({"name":"x"}),
    ] {
        assert!(
            basis(
                &host,
                json!({"operation":"put_action","id":Uuid::new_v4(),"action":wrong})
            )
            .is_err()
        );
    }
    // Uma identidade retirada não volta.
    basis(&host, json!({"operation":"remove","id":automatic})).unwrap();
    assert!(basis(&host, json!({"operation":"put_action","id":automatic,"action":action("Peso", "self_weight", "permanent", json!([{"self_weight":{}}]))})).is_err());
}

/// Escoramento com fluência: a etapa 2 retira a escora central. A ordem é
/// parte do projeto, e trocar as etapas torna o resultado obsoleto.
#[test]
fn stages_from_the_project_follow_the_recorded_order() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, true);
    let weight = put(
        &host,
        "action",
        action(
            "Peso",
            "self_weight",
            "permanent",
            json!([{"self_weight":{}}]),
        ),
    );
    let phi = 2.0;
    let law = put(
        &host,
        "law",
        json!({"id":"concreto","modulus":[[0.0, E]],
        "creep":{"reference_modulus_pa":E,"final_coefficient":phi,"age_factor":[[0.0, 1.0]],"development":{"exponential":{"time_constant_days":100.0}}},"origin":origin()}),
    );
    let on = |m: Uuid| json!({"member_id":m,"age_days":0.0,"law_id":law});
    let first = json!({"name":"Escorada","time_days":0.0,"activate_members":[on(b.members[0]), on(b.members[1])],
        "activate_supports":b.supports,"actions":[{"action_id":weight,"factor":1.0,"activated_only":true}],"steps_after":20});
    let second = json!({"name":"Desescora","time_days":28.0,"remove_supports":[b.supports[2]],"steps_after":40});
    let plan = json!({"name":"Execução","justification":"Sequência do teste.","stages":[first, second],"end_time_days":500.0,"step_grading":2.0});
    let plan_id = put(&host, "stage_plan", plan.clone());
    let request = || {
        DesignRequest::Stages(StageOptions {
            base: slender(),
            plan_id,
        })
    };
    let report = design(&host, request());
    let Some(DesignOutcome::Stages(r)) = &report.outcome else {
        panic!("{:#?}", report.issues)
    };
    let q = RHO * G * 0.2 * 0.5;
    let moment = |k: usize| r.states[k].members[0].stations.last().unwrap().my_nm;
    let l = SPAN / 2.0;
    close(moment(0), q * l * l / 8.0, TOL);
    // Fluência homogênea com apoios rígidos não redistribui.
    close(moment(1), q * l * l / 8.0, TOL);
    close(moment(2), -q * SPAN * SPAN / 8.0, TOL);
    close(moment(3), -q * SPAN * SPAN / 8.0, TOL);
    // Flecha elástica ao retirar a escora e crescimento por fluência da
    // parcela aplicada em 28 dias: a anterior (contínua) tem flecha nula no
    // meio, que estava apoiado.
    let uz = |k: usize| {
        r.states[k]
            .displacements
            .iter()
            .find(|d| d.node == b.middle.to_string())
            .unwrap()
            .translation_m
            .unwrap()[2]
    };
    let elastic = -5.0 * q * SPAN.powi(4) / (384.0 * E * INERTIA);
    close(uz(2), elastic, TOL);
    // A reação de 5qL/8 devolvida em 28 dias flui por 472 dias; a viga
    // contínua continua fluindo desde t = 0, agora sem o apoio: a flecha
    // livre dessa parcela é a diferença entre as duas formas, elástica nula.
    let g = |t: f64| 1.0 - (-t / 100.0_f64).exp();
    close(uz(3), elastic * (1.0 + phi * g(472.0)), 1e-3);
    assert!(r.instant.as_ref().unwrap().reasons.len() >= 2);
    assert_eq!(report.status, "solved");

    let mut swapped = plan;
    swapped["stages"][1]["time_days"] = json!(60.0);
    basis(
        &host,
        json!({"operation":"put_stage_plan","id":plan_id,"plan":swapped}),
    )
    .unwrap();
    assert!(
        !host
            .last_design(DesignKind::Stages)
            .unwrap()
            .unwrap()
            .current
    );
    let later = design(&host, request());
    assert_ne!(later.result_sha256, report.result_sha256);
}

fn wind(zones: Value, natural: f64) -> Value {
    json!({"name":"Vento do ensaio","basic_speed":c(40.0),"air_density_kg_per_m3":c(1.2),
        "factors":[{"name":"topografia","coefficient":c(1.1)}],
        "profile":{"table":{"points":[[5.0, 0.8],[10.0, 1.0]],"interpolation":"stepped"}},"profile_origin":origin(),"ground_z_m":0.0,
        "directions":[{"id":"+X","azimuth_deg":0.0},{"id":"+Y","azimuth_deg":90.0}],"zones":zones,
        "internal":[{"id":"fechado","permeability":"faces estanques","coefficients":[{"direction":"+X","coefficient":c(0.0)},{"direction":"+Y","coefficient":c(0.0)}]},
            {"id":"aberto","permeability":"abertura dominante a barlavento","dominant_opening":{"zone":"face","area_m2":4.0,"description":"porta"},"coefficients":[{"direction":"+X","coefficient":c(0.6)},{"direction":"+Y","coefficient":c(-0.4)}]}],
        "static_domain":{"minimum_frequency_hz":c(1.0),"natural_frequency":{"value_hz":natural,"origin":origin()}}})
}

/// Pilar de 10 m com faixa de fachada: força e momento na base iguais à soma
/// das pressões, na barra e por pavimento, com e sem abertura dominante.
#[test]
fn wind_on_a_column_closes_with_the_pressures() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let ids = setup(&host, 0.4, 0.4);
    let (column, base, top) = member(&host, "column", ids, at([0.0; 3]), at([0.0, 0.0, 10.0]));
    support(&host, base, [true; 6]);
    // Face x = −0,2, largura 4 m, normal externa −X.
    let external = |x: f64, y: f64| json!([{"direction":"+X","pressure":{"coefficient":{"value":c(x)}}},{"direction":"+Y","pressure":{"coefficient":{"value":c(y)}}}]);
    let face = |target: Value| {
        json!([{"id":"face","polygon_m":[[-0.2, 2.0, 0.0],[-0.2, -2.0, 0.0],[-0.2, -2.0, 10.0],[-0.2, 2.0, 10.0]],
        "height_rule":{"strips":{"height_m":1.0}},"external":external(0.8, -0.9),"internal_applies":true,"target":target}])
    };
    let wind_id = put(
        &host,
        "wind",
        wind(face(json!({"member":{"member_id":column}})), 2.0),
    );
    let load = |d: &str, i: &str| json!([{"wind":{"wind_id":wind_id,"direction":d,"internal":i}}]);
    let winds = [
        ("Vento +X", "+X", "fechado"),
        ("Vento +X aberto", "+X", "aberto"),
        ("Vento +Y", "+Y", "aberto"),
    ]
    .map(|(name, d, i)| {
        put(
            &host,
            "action",
            action(name, "wind", "variable", load(d, i)),
        )
    });
    put(&host, "rule", rule("última"));
    // Ventos de direções diferentes não se somam sem que ninguém perceba.
    assert_eq!(
        codes(&combine(&host, Enumeration::Full)),
        ["wind_actions_not_exclusive"]
    );
    put(
        &host,
        "group",
        json!({"name":"Direções do vento","kind":"exclusive","action_ids":winds}),
    );
    // q = ½·1,2·(40·1,1·S)², 4 m de largura, 5 m com S = 0,8 e 5 m com 1,0.
    let q = |s: f64| 0.6 * (44.0 * s) * (44.0 * s);
    let force = |cp: f64| cp * 4.0 * 5.0 * (q(0.8) + q(1.0));
    let moment = |cp: f64| cp * 4.0 * 5.0 * (q(0.8) * 2.5 + q(1.0) * 7.5);
    let check = |host: &ProjectService| {
        let report = combine(host, Enumeration::Full);
        let o = combinations(&report);
        for (case, cp) in [(0, 0.8), (1, 0.2), (2, -0.5)] {
            let r = &o.action_result.as_ref().unwrap().cases[case].reactions[0];
            close(r.force_n[0], -force(cp), TOL);
            close(r.moment_nm[1], -moment(cp), TOL);
        }
        let s = &o.actions[1].wind[0];
        assert!(s.dominant_opening.as_ref().unwrap().contains("porta") && s.method.inside_domain);
        close(s.resultant.force_n[0], force(0.2), TOL);
    };
    check(&host);
    let preview = host.wind_preview(wind_id).unwrap();
    assert_eq!(preview.cases.len(), 4);
    assert_eq!(preview.cases[0].patches.len(), 10);
    // O mesmo vento por pavimentos: resultante igual, com binário nos nós.
    let levels = json!({"levels":{"levels":[{"node_id":base,"bottom_m":0.0,"top_m":4.0},{"node_id":top,"bottom_m":4.0,"top_m":10.0}]}});
    basis(
        &host,
        json!({"operation":"put_wind","id":wind_id,"wind":wind(face(levels), 2.0)}),
    )
    .unwrap();
    check(&host);
    assert_eq!(host.wind_preview(wind_id).unwrap().cases[0].levels.len(), 2);
    // Estrutura flexível: o método estático é bloqueado.
    basis(&host, json!({"operation":"put_wind","id":wind_id,"wind":wind(face(json!({"member":{"member_id":column}})), 0.5)})).unwrap();
    assert!(codes(&combine(&host, Enumeration::Full)).contains(&"wind_static_out_of_domain"));
    assert!(
        host.wind_preview(wind_id)
            .unwrap()
            .static_method_issue
            .is_some()
    );
    // Zona maior que a barra perderia carga: recusada.
    let mut tall = face(json!({"member":{"member_id":column}}));
    tall[0]["polygon_m"] = json!([
        [-0.2, 2.0, 0.0],
        [-0.2, -2.0, 0.0],
        [-0.2, -2.0, 9.0],
        [-0.2, 2.0, 9.0]
    ]);
    tall[0]["polygon_m"][0] = json!([-30.0, 2.0, 0.0]);
    for i in 1..4 {
        tall[0]["polygon_m"][i][0] = json!(-30.0);
    }
    basis(
        &host,
        json!({"operation":"put_wind","id":wind_id,"wind":wind(tall, 2.0)}),
    )
    .unwrap();
    assert!(codes(&combine(&host, Enumeration::Full)).contains(&"wind_zone_far_from_member"));
}

struct Tower {
    base: LinearAnalysisOptions,
    nodes: [Uuid; 2],
    column: [Uuid; 2],
}

const H: f64 = 3.0;
const MASS: f64 = 20_000.0;
const COLUMN_I: f64 = 0.4 * 0.4 * 0.4 * 0.4 / 12.0;

/// Dois pavimentos num pilar em balanço 0,4 × 0,4 m, massas de 20 t. Com
/// `only_top`, a massa do primeiro é desprezível.
fn tower(host: &ProjectService, only_top: bool) -> Tower {
    let ids = setup(host, 0.4, 0.4);
    let (c1, base, n1) = member(host, "column", ids, at([0.0; 3]), at([0.0, 0.0, H]));
    let (c2, _, n2) = member(
        host,
        "column",
        ids,
        json!({"point":"node","node_id":n1}),
        at([0.0, 0.0, 2.0 * H]),
    );
    support(host, base, [true; 6]);
    let mass =
        |node: Uuid, m: f64| json!({"node_id":node,"translational_kg":[m, m, m],"origin":origin()});
    let masses = if only_top {
        json!([mass(n2, MASS)])
    } else {
        json!([mass(n1, MASS), mass(n2, MASS)])
    };
    let base = serde_json::from_value(json!({"formulation_justification":"Referência sem deformação por cortante.","modal":{"modes":if only_top { 2 } else { 4 },"mass_matrix":"lumped","segments_per_member":1,"material_density":false,
        "nodal_masses":masses,"participation":{"directions":["x","y"],"minimum_ratio":0.9,"origin":origin()}}}))
    .unwrap();
    Tower {
        base,
        nodes: [n1, n2],
        column: [c1, c2],
    }
}

fn seismic(t: &Tower, regular_only: bool, masses: [f64; 2]) -> Value {
    let storey = |k: usize| json!({"name":format!("P{}", k + 1),"node_id":t.nodes[k],"height_m":H * (k as f64 + 1.0),"mass_kg":masses[k],"plan_m":[10.0, 6.0]});
    json!({"name":"Sismo do ensaio","site_acceleration":c(1.0),"site_class":"terreno fictício","site_class_origin":origin(),
        "spectrum":{"ground":c(1.0),"plateau":c(2.5),"plateau_start_s":c(0.1),"plateau_end_s":c(0.4)},
        "importance":c(1.2),"system":{"name":"balanço","response_modification":c(3.0),"overstrength":c(2.0),"displacement_amplification":c(2.5),"ductility_requirements":["confinamento fictício"]},
        "categories":[{"name":"única","up_to":c(1.5),"methods":[{"method":"equivalent_static","regular_only":regular_only,"maximum_period_s":c(3.0)},{"method":"response_spectrum","regular_only":false}]}],
        "storeys":[storey(0), storey(1)],"mass_origin":origin(),
        "static_method":{"period_coefficient":c(0.2),"period_exponent":c(0.9),"period_limit":c(1.5),"minimum_coefficient":c(0.01),"distribution_exponent":[[c(0.5), c(1.0)],[c(2.5), c(2.0)]]},
        "accidental_eccentricity":c(0.05),"minimum_spectral_ratio":c(0.85),"drift_limit":c(0.02),
        "regularity":{"soft_storey_ratio":c(0.0),"mass_ratio":c(1.5),"torsion_ratio":c(if regular_only { 1.0 } else { 2.0 })}})
}

/// Períodos, força na base, distribuição, torção e método admissível.
#[test]
fn seismic_static_and_spectral_methods_match_hand_values() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let t = tower(&host, false);
    let id = put(&host, "seismic", seismic(&t, false, [MASS, MASS]));
    let request = |method| {
        DesignRequest::Seismic(Box::new(SeismicOptions {
            base: t.base.clone(),
            seismic_id: id,
            method,
            damping: Some(
                serde_json::from_value(json!({"uniform":{"ratio":0.05,"origin":origin()}}))
                    .unwrap(),
            ),
            modal_combination: Some(prumo_solver::ModalCombination::Cqc),
        }))
    };
    use prumo_mechanics::seismic::SeismicMethod::*;
    let report = design(&host, request(EquivalentStatic));
    let Some(DesignOutcome::Seismic(o)) = &report.outcome else {
        panic!("{:#?}", report.issues)
    };
    // Flexibilidade do balanço: f11 = h³/3EI, f12 = 5h³/6EI, f22 = 8h³/3EI.
    // λ = 1/(ω²·m·h³/EI) é a maior raiz de λ² − 3λ + (8/9 − 25/36) = 0.
    let ei = E * COLUMN_I;
    let lambda = (3.0 + (9.0_f64 - 4.0 * (8.0 / 9.0 - 25.0 / 36.0)).sqrt()) / 2.0;
    let period = 2.0 * std::f64::consts::PI * (lambda * MASS * H.powi(3) / ei).sqrt();
    close(o.directions[0].period_s, period, TOL);
    close(o.directions[1].period_s, period, TOL);
    let used = period.min(1.5 * 0.2 * 6.0_f64.powf(0.9));
    let shear = 2.0 * MASS * 2.5 * (0.4 / used).min(1.0) * 1.2 / 3.0;
    let f = &o.directions[0].static_forces;
    close(f.base_shear_n, shear, TOL);
    let k = 1.0 + (used - 0.5) / 2.0;
    let top = shear * 2.0_f64.powf(k) / (1.0 + 2.0_f64.powf(k));
    close(f.storeys[1].force_n, top, TOL);
    // Reação de força e de torção na base: excentricidade 5 % de 6 m em X.
    let case = |name: &str| o.static_result.cases.iter().find(|c| c.id == name).unwrap();
    close(case("x").reactions[0].force_n[0], -shear, TOL);
    close(
        case("x-tp").reactions[0].moment_nm[2],
        -shear * 0.05 * 6.0,
        TOL,
    );
    close(
        case("y-tn").reactions[0].moment_nm[2],
        shear * 0.05 * 10.0,
        TOL,
    );
    // Deslocamento relativo do topo: Cd·δ/I.
    let d = |n: usize| {
        case("x")
            .displacements
            .iter()
            .find(|d| d.node == t.nodes[n].to_string())
            .unwrap()
            .translation_m
            .unwrap()[0]
    };
    assert!(o.directions[0].storeys[1].design_drift_m >= 2.5 * (d(1) - d(0)) / 1.2 * (1.0 - TOL));
    assert_eq!(o.pending_requirements.len(), 2);
    assert!(o.spectral.is_empty() && !report.engineering_release);

    let report = design(&host, request(ResponseSpectrum));
    let Some(DesignOutcome::Seismic(o)) = &report.outcome else {
        panic!("{:#?}", report.issues)
    };
    for s in &o.spectral {
        assert!(s.scale >= 1.0);
        assert!(s.base_force_n >= 0.85 * s.static_base_shear_n * (1.0 - TOL));
        // Os dois modos com CQC ficam entre o maior modo e a soma.
        let by_mode: Vec<f64> = s.result.modes.iter().map(|m| m.base_shear_n).collect();
        let largest = by_mode.iter().copied().fold(0.0, f64::max);
        assert!(
            s.base_force_n >= largest * (1.0 - 1e-6)
                && s.base_force_n <= by_mode.iter().sum::<f64>()
        );
    }

    // Limite de torção apertado: irregular, o estático fica bloqueado e o
    // espectral continua admitido.
    basis(
        &host,
        json!({"operation":"put_seismic","id":id,"seismic":seismic(&t, true, [MASS, MASS])}),
    )
    .unwrap();
    let blocked = design(&host, request(EquivalentStatic));
    assert_eq!(codes(&blocked), ["seismic_method_not_allowed"]);
    assert!(blocked.issues[0].message.contains("irregular"));
    assert!(design(&host, request(ResponseSpectrum)).outcome.is_some());
    basis(
        &host,
        json!({"operation":"put_seismic","id":id,"seismic":seismic(&t, false, [MASS, 1.2 * MASS])}),
    )
    .unwrap();
    assert_eq!(
        codes(&design(&host, request(EquivalentStatic))),
        ["seismic_mass_mismatch"]
    );
    let _ = t.column;
}

fn tunnel_file(
    unit: &str,
    control: f64,
    dt: f64,
    samples: usize,
    force: impl Fn(f64) -> f64,
) -> String {
    let mut s = String::new();
    for (k, v) in [
        ("format", "prumo-tunel-1".to_owned()),
        ("report", "RT fictício".into()),
        ("laboratory", "Laboratório do ensaio".into()),
        ("author", "Autora".into()),
        ("date", "2026-12-01".into()),
        ("wind_direction_deg", "0".into()),
        ("axis_x", "+X".into()),
        ("axis_y", "+Y".into()),
        ("axis_z", "+Z".into()),
        ("force_unit", unit.into()),
        ("moment_unit", "N.m".into()),
        ("time_unit", "s".into()),
        ("length_scale", "100".into()),
        ("velocity_scale", "5".into()),
        ("density_scale", "1".into()),
        ("control_mean_force_x", control.to_string()),
        ("control_mean_force_y", "0".into()),
    ] {
        s.push_str(&format!("# {k}: {v}\n"));
    }
    s.push_str("time,topo.fx\n");
    for k in 0..samples {
        let t = k as f64 * dt;
        s.push_str(&format!("{t},{}\n", force(t)));
    }
    s
}

/// Túnel: média estática P·L³/3EI, flutuação harmônica com a amplificação de
/// um grau de liberdade, unidade errada recusada, conforto separado.
#[test]
fn tunnel_history_and_gust_match_the_single_degree_solution() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let t = tower(&host, true);
    let stiffness = 3.0 * E * COLUMN_I / (2.0 * H).powi(3);
    let frequency = (stiffness / MASS).sqrt() / (2.0 * std::f64::consts::PI);
    // Escalas: força 25·10⁴, tempo 100/5 = 20.
    let scale = 25.0 * 1.0e4;
    let (mean, amplitude) = (10_000.0, 4_000.0);
    // Metade da frequência natural, vinte períodos inteiros, 80 amostras cada.
    let slow = frequency / 2.0;
    let dt = 1.0 / slow / 80.0 / 20.0;
    let signal = |time: f64| {
        (mean + amplitude * (2.0 * std::f64::consts::PI * slow * 20.0 * time).sin()) / scale
    };
    let request = |content: String, channel: &str| {
        DesignRequest::Tunnel(Box::new(TunnelOptions {
            base: t.base.clone(),
            content,
            channels: vec![TunnelChannelMap {
                channel: channel.into(),
                node_id: t.nodes[1],
            }],
            substeps: 1,
            damping: serde_json::from_value(json!({"uniform":{"ratio":0.05,"origin":origin()}}))
                .unwrap(),
            comfort_node_id: t.nodes[1],
            comfort_limit: Some(
                serde_json::from_value(
                    json!({"peak_acceleration_m_per_s2":1.0e-9,"origin":origin()}),
                )
                .unwrap(),
            ),
        }))
    };
    let good = tunnel_file("N", mean, dt, 1_601, signal);
    let report = design(&host, request(good.clone(), "topo"));
    let Some(DesignOutcome::Tunnel(o)) = &report.outcome else {
        panic!("{:#?}", report.issues)
    };
    let node = o
        .strength
        .nodes
        .iter()
        .find(|n| n.node == t.nodes[1].to_string())
        .unwrap();
    // A média das amostras inclui uma amostra a mais do seno: 1/1601.
    close(node.mean[0], mean / stiffness, 1e-3);
    // Regime permanente: r = 1/2, ξ = 5 %. O transitório inicial soma no
    // máximo r vezes a amplitude permanente.
    let gain = 1.0 / ((1.0_f64 - 0.25).powi(2) + (0.05_f64).powi(2)).sqrt();
    let steady = amplitude / stiffness * gain;
    let peak = node.maximum[0] - node.mean[0];
    assert!(
        peak >= steady * 0.99 && peak <= steady * 1.5,
        "{peak} {steady}"
    );
    assert_eq!(o.comfort.within_limit, Some(false));
    assert!(o.comfort.peak_acceleration_m_per_s2 > 0.0);
    assert_eq!(o.header["author"], "Autora");
    close(o.strength.mean_base_force_n[0], -mean, 1e-3);
    for (content, channel, code) in [
        (
            tunnel_file("kgf", mean, dt, 200, signal),
            "topo",
            "tunnel_control_mismatch",
        ),
        (
            tunnel_file("lb", mean, dt, 200, signal),
            "topo",
            "tunnel_unit",
        ),
        (good, "outro", "tunnel_channel_map"),
    ] {
        assert_eq!(codes(&design(&host, request(content, channel))), [code]);
    }

    // Rajada no mesmo modelo: média = ½ρ·CdA·V²/k no topo.
    let gust = |damping: f64| {
        design(&host, DesignRequest::Gust(Box::new(GustOptions {
            base: t.base.clone(),
            azimuth_deg: 0.0,
            gust: serde_json::from_value(json!({"name":"rajada","air_density_kg_per_m3":1.2,
                "levels":[{"node_id":t.nodes[1],"height_m":6.0,"drag_area_m2":30.0,"mean_speed_m_per_s":25.0,"turbulence_rms_m_per_s":4.0}],
                "spectrum":"von_karman","length_scale_m":60.0,"coherence_decay":10.0,"damping_ratio":damping,"duration_s":600.0,"wind_origin":origin(),"damping_origin":origin()})).unwrap(),
        })))
    };
    let (light, heavy) = (gust(0.01), gust(0.04));
    let get = |r: &DesignReport| match &r.outcome {
        Some(DesignOutcome::Gust(g)) => (**g).clone(),
        _ => panic!("{:#?}", r.issues),
    };
    let (a, b) = (get(&light), get(&heavy));
    close(
        a.strength.mean_displacement_m[0],
        0.5 * 1.2 * 30.0 * 625.0 / stiffness,
        TOL,
    );
    close(a.modes[0].frequency_hz, frequency, TOL);
    assert!(b.comfort.peak_acceleration_m_per_s2[0] < a.comfort.peak_acceleration_m_per_s2[0]);
    assert!(a.strength.gust_factor > 1.0);
}

/// PRU-036 a PRU-045.
#[path = "design_project/checks.rs"]
mod checks;

/// PRU-051.
#[path = "design_project/beam_details.rs"]
mod beam_details;

/// PRU-052.
#[path = "design_project/column_details.rs"]
mod column_details;

/// PRU-046 a PRU-050.
#[path = "design_project/slabs.rs"]
mod slabs;
#[path = "design_project/strut_ties.rs"]
mod strut_ties;
#[path = "design_project/walls.rs"]
mod walls;

/// PRU-053.
#[path = "design_project/surface_details.rs"]
mod surface_details;
