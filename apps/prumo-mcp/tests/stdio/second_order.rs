//! PRU-026: segunda ordem, flambagem elástica e hipóteses de comportamento
//! por um processo MCP real, contra fórmulas fechadas e o mesmo serviço da
//! interface.
use super::*;
use crate::access_tests::sdk_options;
use crate::analysis_tests::{cantilever, edit};
use std::f64::consts::PI;
use uuid::Uuid;

const L: f64 = 4.0;
const H: f64 = 10.0e3;

/// Rigidez à flexão no plano da carga transversal (altura 0,4 m vertical).
fn ei() -> f64 {
    200.0e9 * 0.2 * 0.4_f64.powi(3) / 12.0
}

/// Rigidez do eixo fraco, que governa a flambagem.
fn ei_weak() -> f64 {
    200.0e9 * 0.4 * 0.2_f64.powi(3) / 12.0
}

/// Compressão axial P (N) na ponta do balanço de 4 m, além da carga
/// transversal de 10 kN do modelo base.
fn add_axial(host: &ProjectService, tip: Uuid, p: f64) {
    edit(
        host,
        host.read().unwrap().revision,
        json!({"edit":"add_nodal_action","action":{"name":"Compressão","application_node_id":tip,
        "force":{"values":[-p,0,0],"unit":"newton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},
        "frame":{"kind":"engineering"}}}),
    );
}

fn tip_uz(report: &Value, tip: Uuid) -> f64 {
    report["result"]["cases"][0]["displacements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["node"] == tip.to_string())
        .unwrap()["translation_m"][2]
        .as_f64()
        .unwrap()
}

/// Serviço com escopo de cálculo (o mesmo usado pela interface).
fn calculation(path: &std::path::Path) -> ProjectService {
    ProjectService::open_scoped(
        path,
        prumo_app::ProjectGrant {
            project_id: None,
            scopes: vec![
                prumo_app::AccessScope::Read,
                prumo_app::AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "ui",
    )
    .unwrap()
}

#[tokio::test]
async fn second_order_through_mcp_matches_closed_form_and_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("segunda.prumo");
    let (host, _, tip) = cantilever(&path);
    let pcr = PI * PI * ei_weak() / (4.0 * L * L);
    let p = 0.5 * pcr;
    add_axial(&host, tip, p);
    let revision = host.read().unwrap().revision;
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let listed = client.list_all_tools().await.unwrap();
    let run_tool = listed
        .iter()
        .find(|tool| tool.name == "prumo.analysis.run")
        .unwrap();
    let schema = serde_json::to_string(&run_tool.input_schema).unwrap();
    assert!(schema.contains("second_order") && schema.contains("member_states"));
    assert!(!schema.contains("\"path\"") && !schema.contains("worker"));

    let second_order =
        json!({"formulation":"p_delta","segments_per_member":16,"buckling":{"modes":2}});
    let report = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"second_order":second_order}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    assert_eq!(report["engineering_release"], false);
    // Fórmula fechada da segunda ordem linearizada: Δ = H (tan kL − kL)/(P k).
    let k = (p / ei()).sqrt();
    let exact = H * ((k * L).tan() - k * L) / (p * k);
    let uz = -tip_uz(&report, tip);
    assert!((uz - exact).abs() <= 1.0e-4 * exact, "{uz} {exact}");
    let case = &report["result"]["nonlinear"]["cases"][0];
    assert_eq!(case["state"], "converged");
    // Flambagem pelo eixo fraco: λ₁ = Pcr/P = 2 (Euler engastado-livre).
    let buckling = &case["buckling"];
    assert_eq!(buckling["usable_as_resistance"], false);
    assert_eq!(buckling["lateral_torsional_covered"], false);
    let lambda = buckling["modes"][0]["load_factor"].as_f64().unwrap();
    assert!((lambda - 2.0).abs() <= 1.0e-4 * 2.0, "{lambda}");

    // Registro no grafo: nunca intitulado "Análise linear"; o resumo traz a
    // formulação, as imperfeições (pelo hash das opções) e λ₁ por caso.
    let record = report["record_id"].as_str().unwrap();
    let project = host.read().unwrap();
    let trace = project
        .dependencies
        .results
        .iter()
        .find(|t| t.id.to_string() == record)
        .unwrap();
    assert!(
        trace.name.starts_with("Análise de segunda ordem (P-Δ)"),
        "{}",
        trace.name
    );
    let payload = serde_json::to_value(&trace.payload).unwrap();
    assert_eq!(
        payload["second_order"]["formulation"], "p_delta",
        "{payload}"
    );
    assert_eq!(
        payload["second_order"]["settings_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    let recorded = payload["second_order"]["first_critical_factors"][0]
        .as_f64()
        .unwrap();
    assert_eq!(recorded, lambda);
    drop(project);
    // Tolerância acima do teto do motor: publicada no esquema e recusada.
    assert!(
        schema.contains("\"force_tolerance\":{\"exclusiveMinimum\":0,\"maximum\""),
        "{schema}"
    );
    let options: prumo_app::LinearAnalysisOptions = serde_json::from_value(
        json!({"formulation":"euler_bernoulli","second_order":{"formulation":"p_delta","force_tolerance":0.5}}),
    )
    .unwrap();
    let loose = calculation(&path)
        .run_linear_analysis(
            host.read().unwrap().revision,
            options,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(loose.status, "refused", "{}", loose.status);

    // O mesmo serviço chamado diretamente dá a mesma resposta numérica.
    let options: prumo_app::LinearAnalysisOptions = serde_json::from_value(
        json!({"formulation":"euler_bernoulli","second_order":second_order}),
    )
    .unwrap();
    let direct = ProjectService::open_scoped(
        &path,
        prumo_app::ProjectGrant {
            project_id: None,
            scopes: vec![
                prumo_app::AccessScope::Read,
                prumo_app::AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "ui",
    )
    .unwrap()
    .run_linear_analysis(
        host.read().unwrap().revision,
        options,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        report["result"]["cases"],
        serde_json::to_value(&direct.result.as_ref().unwrap().cases).unwrap()
    );
    assert_eq!(
        report["result"]["nonlinear"],
        serde_json::to_value(&direct.result.as_ref().unwrap().nonlinear).unwrap()
    );

    // Imperfeição sem origem: o motor recusa, nada é aprovado.
    let revision = host.read().unwrap().revision;
    let refused = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"second_order":{"formulation":"p_delta",
            "imperfections":[{"global_sway":{"direction":[1,0,0],"ratio":0.005,
            "origin":{"source":" ","justification":"x"}}}]}}),
    )
    .await;
    assert_eq!(refused["status"], "refused", "{refused}");
    assert!(refused["result"]["cases"].as_array().unwrap().is_empty());
    // Hipótese de comportamento sem segunda ordem ou com barra inexistente:
    // recusa antes do cálculo.
    let revision = host.read().unwrap().revision;
    let member = host.read().unwrap().model.analytical_members[0].id;
    let refused = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"member_states":[{"member_id":member,
            "behavior":"tension_only","justification":"Tirante de ensaio."}]}),
    )
    .await;
    assert_eq!(refused["status"], "refused_by_translation");
    assert!(
        refused["translation_issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["code"] == "member_state_requires_second_order")
    );
    // Justificativa acima do limite: recusada pelo serviço (não só pelo esquema).
    let options: prumo_app::LinearAnalysisOptions = serde_json::from_value(json!({
        "formulation":"euler_bernoulli","second_order":{"formulation":"first_order"},
        "member_states":[{"member_id":member,"behavior":"tension_only",
            "justification":"j".repeat(prumo_domain::mechanics::MAX_JUSTIFICATION_CHARACTERS + 1)}]}))
    .unwrap();
    let long = calculation(&path)
        .run_linear_analysis(
            host.read().unwrap().revision,
            options,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    assert!(
        long.translation_issues
            .iter()
            .any(|i| i.code == "member_state_justification_too_long"),
        "{:?}",
        long.translation_issues
    );
    let revision = host.read().unwrap().revision;
    let refused = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"second_order":{"formulation":"first_order"},
            "member_states":[{"member_id":Uuid::new_v4(),"behavior":{"cable":{"pretension_n":10}},"justification":"x"}]}),
    )
    .await;
    assert!(
        refused["translation_issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["code"] == "unknown_member_state"),
        "{refused}"
    );

    // PRU-025 com PRU-026: ações transferidas resolvidas em P-Δ (peso
    // próprio e carga pontual na barra) sem livro de balanço publicado, e
    // rastreio recusado com código.
    let member = host.read().unwrap().model.analytical_members[0].id;
    let loads = json!({"self_weight":{},
        "point_loads":[{"id":"equipamento","case_id":"equipamentos","target":{"member":{"member_id":member,"distance_m":2.0}},"force_n":[0.0,0.0,-5000.0]}]});
    let revision = host.read().unwrap().revision;
    let with_loads = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"loads":loads,"second_order":{"formulation":"p_delta","segments_per_member":8}}),
    )
    .await;
    assert_eq!(with_loads["status"], "solved", "{with_loads}");
    let cases: Vec<&str> = with_loads["result"]["nonlinear"]["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["case"].as_str().unwrap())
        .collect();
    assert_eq!(cases, ["acoes", "peso_proprio", "equipamentos"]);
    let ledger = &with_loads["load_balance"];
    assert_eq!(ledger["status"], "not_available", "{ledger}");
    assert!(ledger["cases"].as_array().unwrap().is_empty());
    // Mesmo pedido em análise linear: o livro fecha. Cada caso é resolvido
    // a partir do estado sem tensão: o caso "acoes" (compressão 0,5 Pcr e
    // carga lateral) é amplificado; o peso próprio, sem compressão no seu
    // caso, quase não muda (nada se superpõe entre casos).
    let revision = host.read().unwrap().revision;
    let linear = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"loads":loads}),
    )
    .await;
    assert_eq!(linear["load_balance"]["status"], "closed", "{linear}");
    let tip_case = |report: &Value, case: usize| {
        report["result"]["cases"][case]["displacements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["node"] == tip.to_string())
            .unwrap()["translation_m"][2]
            .as_f64()
            .unwrap()
    };
    // Caso "acoes" em P-Δ: a mesma solução fechada do início (8 subelementos).
    let b = tip_case(&with_loads, 0);
    assert!((-b - exact).abs() <= 1.0e-3 * exact, "{b} {exact}");
    let (a, b) = (tip_case(&linear, 1), tip_case(&with_loads, 1));
    assert!((b - a).abs() <= 1.0e-3 * a.abs(), "{a} {b}");
    let revision = host.read().unwrap().revision;
    let traced = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"loads":{"trace":["equipamento"],"point_loads":loads["point_loads"]},
            "second_order":{"formulation":"p_delta"}}),
    )
    .await;
    assert_eq!(traced["status"], "refused_by_translation", "{traced}");
    assert!(
        traced["translation_issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["code"] == "load_trace_requires_linear_analysis")
    );

    // Acima da carga crítica: instável, sem resultado aceito.
    add_axial(&host, tip, 0.6 * pcr);
    let revision = host.read().unwrap().revision;
    let unstable = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"second_order":{"formulation":"p_delta","segments_per_member":8}}),
    )
    .await;
    assert_eq!(unstable["status"], "unstable", "{unstable}");
    assert!(unstable["result"]["cases"].as_array().unwrap().is_empty());
    assert_eq!(
        unstable["result"]["nonlinear"]["cases"][0]["state"],
        "unstable"
    );
    client.cancel().await.unwrap();
}
