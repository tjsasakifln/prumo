//! PRU-022: tirantes, escoras e cabos gravados no modelo, do projeto ao
//! resultado pelo worker. Coluna engastada de 3 m com duas barras inclinadas
//! até âncoras a 4 m; as respostas esperadas saem da rigidez 2 × 2 do topo
//! escrita à mão, sem código do motor.
use prumo_app::{
    AccessScope, LinearAnalysisOptions, LinearAnalysisReport, ProjectGrant, ProjectService,
};
use prumo_domain::dependencies::ResultState;
use prumo_domain::model::ModelEdit;
use prumo_domain::{LengthUnit, Project};
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

const E: f64 = 200.0e9;
const HEIGHT: f64 = 3.0;
const GUY: f64 = 5.0; // triângulo 3-4-5
const COLUMN_SIDE: f64 = 0.1;
const GUY_SIDE: f64 = 0.02;
/// Escora que não flamba: π²EI/L² = 85 kN contra 12 kN de esforço.
const STRUT_SIDE: f64 = 0.06;
const LOAD_N: f64 = 10.0e3;
/// Fixada antes da comparação.
const TOLERANCE: f64 = 1.0e-7;

struct Mast {
    service: ProjectService,
    top: Uuid,
    anchors: [Uuid; 2],
    guys: [Uuid; 2],
    _directory: tempfile::TempDir,
}

fn edit(service: &ProjectService, value: Value) -> Result<Project, String> {
    let edit: ModelEdit = serde_json::from_value(value).unwrap();
    service
        .edit_model(service.read().unwrap().revision, edit)
        .map_err(|e| e.to_string())
}

fn mast(guy_side: f64) -> Mast {
    let directory = tempfile::tempdir().unwrap();
    let service = ProjectService::open_scoped(
        directory.path().join("mastro.prumo"),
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
    service.create("Mastro", LengthUnit::Metre).unwrap();
    let project = edit(
        &service,
        json!({"edit":"add_material","material":{"name":"Aço","family":"steel",
            "elastic_modulus":{"value":200,"unit":"gigapascal"},
            "density":{"value":7850,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.3}}),
    )
    .unwrap();
    let material = project.model.materials[0].id;
    let section = |side: f64| {
        let id = Uuid::new_v4();
        edit(
            &service,
            json!({"edit":"put_catalog_entry","entry":{"id":id,"revision":1,"name":format!("Quadrada {side}"),
                "source":{"publisher":"Prumo ensaio","reference":"Dimensões do teste","edition":"1","revision":"1",
                    "data_license":"Dado original de ensaio","original_record":null},
                "applicability":[],"customization":null,
                "payload":{"kind":"section","shape":{"kind":"rectangle","width_m":side,"height_m":side}}}}),
        )
        .unwrap();
        id
    };
    let (column, guy) = (section(COLUMN_SIDE), section(guy_side));
    let bar = |name: &str,
               kind: &str,
               a: [f64; 3],
               b: [f64; 3],
               section: Uuid,
               end: Option<Uuid>| {
        let at =
            |p: [f64; 3]| json!({"point":"coordinates","position":{"values":p,"unit":"metre"}});
        let project = edit(
            &service,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":Uuid::new_v4(),"input":{
                "name":name,"kind":kind,"path":{"kind":"straight","start":at(a),"end":at(b)},
                "material_id":material,"sections":[{"fraction":0,"section_id":section}],
                "variation":"constant","alignment":"centroid",
                "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,
                "connections":[null,end]}}}),
        )
        .unwrap();
        let member = project.model.analytical_members.last().unwrap();
        (member.id, member.start_node_id, member.end_node_id)
    };
    let up = [0.0, 0.0, HEIGHT];
    let (_, base, top) = bar("Coluna", "column", [0.0; 3], up, column, None);
    let left = bar(
        "Tirante esquerdo",
        "bar",
        [-4.0, 0.0, 0.0],
        up,
        guy,
        Some(top),
    );
    let right = bar(
        "Tirante direito",
        "bar",
        [4.0, 0.0, 0.0],
        up,
        guy,
        Some(top),
    );
    for (name, node) in [("Base", base), ("Âncora E", left.1), ("Âncora D", right.1)] {
        let fixed = json!({"kind":"fixed"});
        edit(
            &service,
            json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
                "name":name,"node_id":node,"frame":{"kind":"engineering"},"conditions":vec![fixed; 6],
                "template":"fixed","justification":"Bloco de ensaio."}}}),
        )
        .unwrap();
    }
    edit(
        &service,
        json!({"edit":"add_nodal_action","action":{"name":"Vento","application_node_id":top,
            "force":{"values":[LOAD_N,0,0],"unit":"newton"},
            "couple":{"values":[0,0,0],"unit":"newton_metre"},"frame":{"kind":"engineering"}}}),
    )
    .unwrap();
    Mast {
        service,
        top,
        anchors: [left.1, right.1],
        guys: [left.0, right.0],
        _directory: directory,
    }
}

fn one_way(member: Uuid, behavior: Value) -> Value {
    json!({"edit":"edit_mechanics","command":{"operation":"put_one_way_member","id":Uuid::new_v4(),
        "member":{"member_id":member,"behavior":behavior,"justification":"Barra esbelta de contraventamento."}}})
}

fn run(service: &ProjectService, options: Value) -> LinearAnalysisReport {
    let mut value = json!({"formulation":"euler_bernoulli"});
    value
        .as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    let options: LinearAnalysisOptions = serde_json::from_value(value).unwrap();
    let revision = service.read().unwrap().revision;
    service
        .run_linear_analysis(revision, options, &AtomicBool::new(false))
        .unwrap()
}

fn first_order(service: &ProjectService) -> LinearAnalysisReport {
    let report = run(
        service,
        json!({"second_order":{"formulation":"first_order","segments_per_member":1}}),
    );
    assert_eq!(report.status, "solved", "{report:#?}");
    report
}

/// Deslocamento (x, z) do topo.
fn top(mast: &Mast, report: &LinearAnalysisReport) -> [f64; 2] {
    let t = report.result.as_ref().unwrap().cases[0]
        .displacements
        .iter()
        .find(|d| d.node == mast.top.to_string())
        .unwrap()
        .translation_m
        .unwrap();
    assert!(t[1].abs() < 1e-12);
    [t[0], t[2]]
}

/// Força da barra inclinada `side` (tração positiva), pela reação da âncora.
fn tension(mast: &Mast, report: &LinearAnalysisReport, side: usize) -> f64 {
    let force = report.result.as_ref().unwrap().cases[0]
        .reactions
        .iter()
        .find(|r| r.node == mast.anchors[side].to_string())
        .map_or([0.0; 3], |r| r.force_n);
    // A âncora puxa a barra para baixo quando ela está tracionada.
    -force[2] / (HEIGHT / GUY)
}

fn codes(report: &LinearAnalysisReport) -> Vec<&str> {
    report
        .translation_issues
        .iter()
        .map(|i| i.code.as_str())
        .collect()
}

#[track_caller]
fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= TOLERANCE * expected.abs(),
        "{actual} != {expected}"
    );
}

/// Rigidezes à mão: coluna em balanço (x), coluna axial (z) e barra inclinada.
fn stiffness(guy_side: f64) -> (f64, f64, f64) {
    let inertia = COLUMN_SIDE.powi(4) / 12.0;
    (
        3.0 * E * inertia / HEIGHT.powi(3),
        E * COLUMN_SIDE.powi(2) / HEIGHT,
        E * guy_side.powi(2) / GUY,
    )
}

/// Uma única barra ativa, com cosseno 0,8 em x e 0,6 em z.
fn one_active(guy_side: f64) -> ([f64; 2], f64) {
    let (kx, kz, k) = stiffness(guy_side);
    let (a, b, c) = (kx + 0.64 * k, 0.48 * k, kz + 0.36 * k);
    let u = LOAD_N * c / (a * c - b * b);
    let w = -b * u / c;
    ([u, w], k * (0.8 * u + 0.6 * w))
}

#[test]
fn stored_ties_work_only_in_tension_and_the_linear_analysis_refuses_them() {
    let mast = mast(GUY_SIDE);
    // Sem a hipótese, a análise linear trata as duas barras como bilaterais.
    let bilateral = run(&mast.service, json!({}));
    assert_eq!(bilateral.status, "solved");
    assert!(tension(&mast, &bilateral, 1) < -1.0, "direita comprimida");
    for guy in mast.guys {
        edit(&mast.service, one_way(guy, json!({"kind":"tension_only"}))).unwrap();
    }
    // Gravar a hipótese torna obsoleto o resultado que a ignorava.
    let project = mast.service.read().unwrap();
    let old = bilateral.record_id.unwrap();
    let trace = project.dependencies.results.iter().find(|t| t.id == old);
    assert_eq!(trace.unwrap().state, ResultState::Stale);

    let linear = run(&mast.service, json!({}));
    assert!(linear.result.is_none(), "{linear:#?}");
    assert!(codes(&linear).contains(&"member_state_requires_second_order"));
    let issue = &linear.translation_issues[0];
    assert!(mast.guys.iter().all(|g| issue.entity_ids.contains(g)));

    let report = first_order(&mast.service);
    let (expected, force) = one_active(GUY_SIDE);
    let actual = top(&mast, &report);
    close(actual[0], expected[0]);
    close(actual[1], expected[1]);
    close(tension(&mast, &report, 0), force);
    assert_eq!(tension(&mast, &report, 1), 0.0, "tirante direito frouxo");
}

#[test]
fn stored_struts_work_only_in_compression() {
    let mast = mast(STRUT_SIDE);
    for guy in mast.guys {
        edit(
            &mast.service,
            one_way(guy, json!({"kind":"compression_only"})),
        )
        .unwrap();
    }
    let report = first_order(&mast.service);
    // Simetria: agora trabalha a barra direita, comprimida, e o topo sobe.
    let (expected, force) = one_active(STRUT_SIDE);
    let actual = top(&mast, &report);
    close(actual[0], expected[0]);
    close(actual[1], -expected[1]);
    close(tension(&mast, &report, 1), -force);
    assert_eq!(tension(&mast, &report, 0), 0.0);
}

/// A barra de 2 cm flamba com 1,05 kN (π²EI/L²); com 12 kN não há resultado.
#[test]
fn slender_strut_above_the_euler_load_gives_no_result() {
    let mast = mast(GUY_SIDE);
    for guy in mast.guys {
        edit(
            &mast.service,
            one_way(guy, json!({"kind":"compression_only"})),
        )
        .unwrap();
    }
    let report = run(
        &mast.service,
        json!({"second_order":{"formulation":"first_order","segments_per_member":1}}),
    );
    assert_eq!(report.status, "unstable");
    let result = report.result.unwrap();
    assert!(result.cases.is_empty());
    let id = mast.guys[1].to_string();
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "axial_member_buckling" && d.message.contains(&id))
    );
}

#[test]
fn stored_cables_keep_both_sides_active_through_the_pretension() {
    const T0: f64 = 20.0e3;
    let mast = mast(GUY_SIDE);
    for guy in mast.guys {
        let cable = json!({"kind":"cable","pretension_n":T0});
        edit(&mast.service, one_way(guy, cable)).unwrap();
    }
    let report = first_order(&mast.service);
    let (kx, kz, k) = stiffness(GUY_SIDE);
    let u = LOAD_N / (kx + 2.0 * 0.64 * k);
    let w = -2.0 * 0.6 * T0 / (kz + 2.0 * 0.36 * k);
    let actual = top(&mast, &report);
    close(actual[0], u);
    close(actual[1], w);
    for (side, sign) in [(0, 1.0), (1, -1.0)] {
        let force = T0 + k * (sign * 0.8 * u + 0.6 * w);
        assert!(force > 0.0);
        close(tension(&mast, &report, side), force);
    }
}

#[test]
fn contradictory_or_repeated_hypotheses_are_refused() {
    let mast = mast(GUY_SIDE);
    let [left, right] = mast.guys;
    let tie = json!({"kind":"tension_only"});
    let before = mast.service.read().unwrap();
    for (value, reason) in [
        (one_way(Uuid::new_v4(), tie.clone()), "inexistente"),
        (
            one_way(left, json!({"kind":"cable","pretension_n":-1})),
            "protensão",
        ),
    ] {
        let error = edit(&mast.service, value).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }
    let mut unjustified = one_way(left, tie.clone());
    unjustified["command"]["member"]["justification"] = json!(" ");
    assert!(
        edit(&mast.service, unjustified)
            .unwrap_err()
            .contains("justificativa")
    );
    assert_eq!(mast.service.read().unwrap(), before);

    edit(&mast.service, one_way(left, tie.clone())).unwrap();
    let again = edit(&mast.service, one_way(left, tie)).unwrap_err();
    assert!(again.contains("outra hipótese"), "{again}");
    // Liberar rotação de barra que só tem rigidez axial é contraditório.
    let c = json!({"kind":"continuous"});
    let hinge = json!([c, c, c, c, {"kind":"released"}, c]);
    let release = edit(
        &mast.service,
        json!({"edit":"edit_mechanics","command":{"operation":"put_release","id":Uuid::new_v4(),"release":{
            "member_id":left,"end":"start","conditions":hinge,"template":"hinge","justification":"Pino."}}}),
    )
    .unwrap_err();
    assert!(release.contains("Tirante esquerdo"), "{release}");

    // A mesma barra no modelo e no pedido: recusada. Outra barra: soma.
    let state =
        |member| json!([{"member_id":member,"behavior":"tension_only","justification":"Pedido."}]);
    let second = json!({"formulation":"first_order","segments_per_member":1});
    let twice = run(
        &mast.service,
        json!({"second_order":second,"member_states":state(left)}),
    );
    assert!(
        codes(&twice).contains(&"duplicate_member_state"),
        "{twice:#?}"
    );
    let both = run(
        &mast.service,
        json!({"second_order":second,"member_states":state(right)}),
    );
    assert_eq!(both.status, "solved");
    close(top(&mast, &both)[0], one_active(GUY_SIDE).0[0]);

    // A análise modal também não pode ignorar a hipótese.
    let modal = run(
        &mast.service,
        json!({"modal":{"modes":1,"mass_matrix":"consistent","participation":{
            "directions":["x"],"minimum_ratio":0.5,
            "origin":{"source":"Ensaio","justification":"Critério do ensaio."}}}}),
    );
    assert!(modal.result.is_none());
    assert!(
        codes(&modal).contains(&"modal_nonlinear_analysis_present"),
        "{modal:#?}"
    );
}
