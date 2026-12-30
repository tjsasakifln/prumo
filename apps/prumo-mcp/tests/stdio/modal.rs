//! PRU-028: modos próprios, massas e participação modal por um processo MCP
//! real, contra a fórmula fechada de Euler-Bernoulli e o mesmo serviço da
//! interface.
use super::*;
use crate::access_tests::sdk_options;
use crate::analysis_tests::{cantilever, edit};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

const L: f64 = 4.0;
const RHO: f64 = 7850.0;
const AREA: f64 = 0.2 * 0.4;
/// β₁L e β₂L do balanço (raízes de cos βL · cosh βL = −1).
const BETA_1: f64 = 1.875_104_068_711_961;

/// Tolerâncias fixadas antes da comparação: 16 subelementos, massa
/// consistente (erro de discretização medido no motor, 1e-5 no balanço).
const FREQUENCY_TOLERANCE: f64 = 1.0e-5;
const MASS_TOLERANCE: f64 = 1.0e-9;
/// Limite publicado de modos e gravidade padrão (valores independentes do
/// código do motor, conferidos contra o esquema e o livro-razão).
const MAX_MODES: u32 = 100;
const GRAVITY: f64 = 9.806_65;

fn omega(ei: f64) -> f64 {
    BETA_1 * BETA_1 / (L * L) * (ei / (RHO * AREA)).sqrt()
}

fn ei_weak() -> f64 {
    200.0e9 * 0.4 * 0.2_f64.powi(3) / 12.0
}

fn ei_strong() -> f64 {
    200.0e9 * 0.2 * 0.4_f64.powi(3) / 12.0
}

fn origin(source: &str) -> Value {
    json!({"source":source,"justification":"Valor declarado no ensaio, não normativo."})
}

fn modal(extra: Value) -> Value {
    let mut base = json!({"modes":2,"mass_matrix":"consistent","segments_per_member":16,
        "participation":{"directions":["y","z"],"minimum_ratio":0.6,"origin":origin("Critério do ensaio")}});
    for (key, value) in extra.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

pub(crate) fn calculation(path: &std::path::Path) -> ProjectService {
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

fn no_modal_values(report: &Value) {
    let modal = &report["result"]["modal"];
    if modal.is_null() {
        return;
    }
    assert_ne!(modal["state"], "converged", "{modal}");
    assert!(modal["modes"].as_array().unwrap().is_empty(), "{modal}");
    assert!(modal["participation"].as_array().unwrap().is_empty());
    assert!(modal["mass"].is_null() && modal["sturm"].is_null());
}

#[tokio::test]
async fn modal_analysis_through_mcp_matches_euler_bernoulli_and_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("modal.prumo");
    let (host, material_id, tip) = cantilever(&path);
    let rev = || host.read().unwrap().revision;
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let listed = client.list_all_tools().await.unwrap();
    let run_tool = listed
        .iter()
        .find(|tool| tool.name == "prumo.analysis.run")
        .unwrap();
    let schema = serde_json::to_string(&run_tool.input_schema).unwrap();
    assert!(schema.contains("\"modal\"") && schema.contains("nodal_masses"));
    assert!(schema.contains("actions_as_mass") && schema.contains("minimum_ratio"));
    assert!(!schema.contains("\"path\"") && !schema.contains("worker"));
    assert!(
        schema.contains(&format!("\"maximum\":{}", MAX_MODES)),
        "{schema}"
    );

    let report = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":rev(),"modal":modal(json!({}))}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    assert_eq!(report["engineering_release"], false);
    let result = &report["result"]["modal"];
    assert_eq!(result["state"], "converged", "{result}");
    let modes = result["modes"].as_array().unwrap();
    assert_eq!(modes.len(), 2);
    for (mode, ei) in modes.iter().zip([ei_weak(), ei_strong()]) {
        let w = mode["angular_frequency_rad_per_s"].as_f64().unwrap();
        let exact = omega(ei);
        assert!(
            (w - exact).abs() <= FREQUENCY_TOLERANCE * exact,
            "{w} {exact}"
        );
        // Frequência, unidade e normalização acompanham cada modo exportado.
        assert!(mode["frequency_hz"].as_f64().unwrap() > 0.0);
        assert_eq!(mode["normalization"], "mass");
        assert!(mode["units"].as_str().unwrap().contains("kg"), "{mode}");
        assert!(!mode["shape"].as_array().unwrap().is_empty());
    }
    let ledger = &result["mass"];
    let total = RHO * AREA * L;
    for k in 0..3 {
        let declared = ledger["total_kg"][k].as_f64().unwrap();
        assert!(
            (declared - total).abs() <= MASS_TOLERANCE * total,
            "{ledger}"
        );
    }
    assert_eq!(result["participation_criterion_met"], true);
    assert_eq!(result["sturm"]["passed"], true);
    // A2: uma única fonte de massa própria, o peso próprio da PRU-025, com
    // fechamento Σ peso próprio / g = massa própria (livro de balanço).
    let source = &ledger["sources"][0];
    assert_eq!(source["id"], "massa_propria");
    assert_eq!(source["nature"], "self_weight");
    assert_eq!(source["factor"], 1.0);
    let weight = report["load_balance"]["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["case"] == "peso_proprio")
        .unwrap()["applied_force_n"][2]
        .as_f64()
        .unwrap();
    let self_mass = source["mass_kg"][2].as_f64().unwrap();
    assert!(
        (-weight / GRAVITY - self_mass).abs() <= MASS_TOLERANCE * self_mass,
        "{weight} {self_mass}"
    );

    // Registro no grafo: "Análise modal", com o resumo das massas e modos.
    let record = report["record_id"].as_str().unwrap();
    let project = host.read().unwrap();
    let trace = project
        .dependencies
        .results
        .iter()
        .find(|t| t.id.to_string() == record)
        .unwrap();
    assert_eq!(trace.name, "Análise modal converged");
    let payload = serde_json::to_value(&trace.payload).unwrap();
    assert_eq!(payload["modal"]["state"], "converged", "{payload}");
    assert_eq!(payload["modal"]["mass_matrix"], "consistent");
    assert_eq!(payload["modal"]["modes"], 2);
    assert_eq!(
        payload["modal"]["first_frequency_hz"],
        modes[0]["frequency_hz"]
    );
    drop(project);

    // O mesmo serviço chamado diretamente dá a mesma resposta numérica.
    let options: prumo_app::LinearAnalysisOptions =
        serde_json::from_value(json!({"formulation":"euler_bernoulli","modal":modal(json!({}))}))
            .unwrap();
    let direct = calculation(&path)
        .run_linear_analysis(
            host.read().unwrap().revision,
            options,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        *result,
        serde_json::to_value(&direct.result.as_ref().unwrap().modal).unwrap()
    );

    // Critério de participação mais exigente: registrado como não atendido,
    // nunca aprovado, e os modos continuam com seus valores.
    let strict = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":rev(),"modal":modal(json!({"participation":
            {"directions":["y"],"minimum_ratio":0.95,"origin":origin("Critério exigente")}}))}),
    )
    .await;
    assert_eq!(
        strict["result"]["modal"]["participation_criterion_met"],
        false
    );
    assert!(
        strict["result"]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "modal_truncation"),
        "{strict}"
    );

    // Ações variáveis como massa, com fator declarado: m = fator·W/g somada
    // uma única vez à massa própria.
    let with_actions = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":rev(),"modal":modal(json!({"actions_as_mass":
            {"nature":"variable","factor":0.3,"origin":origin("Fator de ensaio")}}))}),
    )
    .await;
    let ledger = &with_actions["result"]["modal"]["mass"];
    let expected = total + 0.3 * 10.0e3 / GRAVITY;
    let declared = ledger["total_kg"][2].as_f64().unwrap();
    assert!(
        (declared - expected).abs() <= MASS_TOLERANCE * expected,
        "{ledger}"
    );
    let w = with_actions["result"]["modal"]["modes"][0]["angular_frequency_rad_per_s"]
        .as_f64()
        .unwrap();
    assert!(w < modes[0]["angular_frequency_rad_per_s"].as_f64().unwrap());

    // A1: peso próprio contado duas vezes, por qualquer caminho, é recusado
    // antes do cálculo; o rótulo do pedido não basta.
    for (args, code) in [
        (
            json!({"modal":modal(json!({"actions_as_mass":
                {"nature":"self_weight","factor":1,"origin":origin("Peso próprio")}}))}),
            "self_weight_mass_duplicated",
        ),
        (
            json!({"modal":modal(json!({"actions_as_mass":
                {"nature":"permanent","factor":1,"origin":origin("Permanente")}}))}),
            "actions_mass_may_contain_self_weight",
        ),
        (
            json!({"modal":modal(json!({})),"loads":{"self_weight":{}}}),
            "modal_self_weight_twice",
        ),
        (
            json!({"modal":modal(json!({"material_density":false})),
                "loads":{"self_weight":{"direction":[0,0.6,-0.8]}}}),
            "modal_gravity_direction_not_supported",
        ),
        (
            json!({"modal":modal(json!({})),"second_order":{"formulation":"p_delta"}}),
            "modal_nonlinear_analysis_present",
        ),
    ] {
        let mut args = args;
        args["expected_revision"] = json!(rev());
        let refused = call(&client, "prumo.analysis.run", args).await;
        assert_eq!(
            refused["status"], "refused_by_translation",
            "{code}: {refused}"
        );
        assert!(
            serde_json::to_string(&refused["translation_issues"])
                .unwrap()
                .contains(code),
            "{code}: {refused}"
        );
        no_modal_values(&refused);
    }
    // Com a declaração explícita de que as ações não contêm peso próprio,
    // as ações permanentes somam W/g uma única vez à massa própria.
    let declared = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":rev(),"modal":modal(json!({"actions_as_mass":
            {"nature":"permanent","factor":1,"excludes_self_weight":true,
             "origin":origin("Permanente sem peso próprio")}}))}),
    )
    .await;
    let ledger = &declared["result"]["modal"]["mass"];
    let expected = total + 10.0e3 / GRAVITY;
    assert!(
        (ledger["total_kg"][2].as_f64().unwrap() - expected).abs() <= MASS_TOLERANCE * expected,
        "{ledger}"
    );
    let natures: Vec<&Value> = ledger["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["nature"])
        .collect();
    assert_eq!(natures, [&json!("self_weight"), &json!("permanent")]);

    // Massa nodal sem origem, negativa, nó inexistente e modos fora do
    // limite: recusados no serviço ou no motor, sem nenhum valor modal.
    for (extra, code) in [
        (
            json!({"nodal_masses":[{"node_id":tip,"translational_kg":[10,10,10],
                "origin":{"source":" ","justification":"x"}}]}),
            "mass_without_origin",
        ),
        (
            json!({"nodal_masses":[{"node_id":tip,"translational_kg":[-10,0,0],
                "origin":origin("Massa negativa")}]}),
            "negative_mass",
        ),
        (json!({"modes":MAX_MODES + 1}), "invalid_modal_settings"),
        (
            json!({"nodal_masses":[{"node_id":Uuid::new_v4(),"translational_kg":[10,10,10],
                "origin":origin("Nó inexistente")}]}),
            "unknown_mass_node",
        ),
    ] {
        let refused = call(
            &client,
            "prumo.analysis.run",
            json!({"expected_revision":rev(),"modal":modal(extra)}),
        )
        .await;
        assert!(
            refused["status"] == "refused" || refused["status"] == "refused_by_translation",
            "{refused}"
        );
        assert!(
            serde_json::to_string(&refused).unwrap().contains(code),
            "{code} {refused}"
        );
        no_modal_values(&refused);
    }

    // Massa sem nenhuma origem: estado próprio, sem frequência.
    let massless = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":rev(),"modal":modal(json!({"material_density":false}))}),
    )
    .await;
    assert_eq!(
        massless["result"]["modal"]["state"], "no_mass",
        "{massless}"
    );
    no_modal_values(&massless);

    // Estudo de malha com a opção modal: recusado explicitamente.
    let study = call(
        &client,
        "prumo.analysis.mesh_study",
        json!({"expected_revision":rev(),"modal":modal(json!({}))}),
    )
    .await;
    assert!(
        serde_json::to_string(&study)
            .unwrap()
            .contains("modal_mesh_study_not_supported")
    );

    // Mudança de densidade do material: o resultado modal deixa de ser atual.
    let accepted = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":rev(),"modal":modal(json!({}))}),
    )
    .await;
    assert_eq!(accepted["result"]["modal"]["state"], "converged");
    let last = call(&client, "prumo.analysis.last", json!({})).await;
    assert_eq!(last["current"], true);
    edit(
        &host,
        host.read().unwrap().revision,
        json!({"edit":"set_material","material_id":material_id,"material":{"name":"Aço","family":"steel",
            "elastic_modulus":{"value":200.0,"unit":"gigapascal"},
            "density":{"value":7800,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.3}}),
    );
    let last = call(&client, "prumo.analysis.last", json!({})).await;
    assert_eq!(last["current"], false);
    client.cancel().await.unwrap();
}

/// A2: laje sobre pilares. A massa própria é o peso próprio da PRU-025 com
/// as deduções do volume comum pilar-laje, não o volume integral, e fecha
/// com o livro de balanço: Σ peso próprio / g = massa própria.
#[tokio::test]
async fn self_mass_is_the_deducted_self_weight_of_the_load_ledger() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("laje.prumo");
    let (host, _) = crate::analysis_tests::slab_on_columns(&path);
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let report = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":host.read().unwrap().revision,"modal":modal(json!({
            "modes":4,"segments_per_member":4,
            "participation":{"directions":["x","y"],"minimum_ratio":0.5,"origin":origin("Critério do ensaio")}}))}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    let modal = &report["result"]["modal"];
    assert_eq!(modal["state"], "converged", "{modal}");
    let ledger = &report["load_balance"];
    let records = serde_json::to_string(ledger).unwrap();
    assert!(records.contains("deducao_sobreposicao"), "{ledger}");
    let weight = ledger["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["case"] == "peso_proprio")
        .unwrap()["applied_force_n"][2]
        .as_f64()
        .unwrap();
    let self_mass = modal["mass"]["sources"][0]["mass_kg"][2].as_f64().unwrap();
    assert!(
        (-weight / GRAVITY - self_mass).abs() <= MASS_TOLERANCE * self_mass,
        "{weight} {self_mass}"
    );
    // Volume integral (laje 4 × 4 × 0,2 e quatro pilares 0,3 × 0,3 × 3):
    // a massa deduzida é menor.
    let integral = 2500.0 * (4.0 * 4.0 * 0.2 + 4.0 * 0.3 * 0.3 * 3.0);
    assert!(
        self_mass < integral * (1.0 - 1.0e-4),
        "{self_mass} {integral}"
    );
    client.cancel().await.unwrap();
}

/// PRU-029: espectro e histórico pelo processo MCP, com a carga nodal do
/// modelo, contra valores à mão e o mesmo serviço da interface.
#[tokio::test]
async fn dynamic_response_through_mcp_matches_hand_values_and_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("dinamica.prumo");
    let (host, _, tip) = cantilever(&path);
    let revision = host.read().unwrap().revision;
    let client = sdk_options(&path, &["--scopes", "read,calculation"], false).await;
    let sa = 2.0;
    let period = 2.0 * PI_2 / omega(ei_strong());
    let step = 1.0e-4;
    let steps = (1.5 * period / step).ceil();
    let duration = steps * step;
    let dynamic = json!({"damping":{"uniform":{"ratio":0.0,"origin":origin("Ensaio")}},
        "spectra":[{"id":"plano","origin":origin("Curva do ensaio"),
            "spectra":[{"direction":"z","points":[[0,sa],[5,sa]]}],
            "modal_combination":"cqc","directional_combination":"srss"}],
        "histories":[{"id":"degrau","origin":origin("Degrau do ensaio"),
            "excitation":{"load_case":{"case":"acoes"}},
            "signal":{"points":{"points":[[0,1],[duration,1]]}},
            "step_s":step,"duration_s":duration,"monitor":[tip]}]});
    let report = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"modal":modal(json!({"segments_per_member":32})),"dynamic":dynamic}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    let result = &report["result"];
    let answer = &result["dynamic"];
    let spectrum = &answer["spectra"][0];
    assert_eq!(spectrum["concurrent"], false);
    // Massa efetiva do primeiro modo do balanço: 0,6131·ρAL. A massa do
    // trecho junto ao engaste, em graus restringidos, não participa: com 16
    // trechos o desvio é 1,4e-4 e com 32 fica abaixo da tolerância.
    let shear = spectrum["modes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["base_shear_n"].as_f64().unwrap())
        .fold(0.0, f64::max);
    let expected = 0.613_076 * RHO * AREA * L * sa;
    assert!(
        (shear - expected).abs() <= 1.0e-4 * expected,
        "{shear} {expected}"
    );
    // Degrau sem amortecimento: o modo dominante dobra e os omitidos entram
    // estáticos; o pico fica entre 1,9 e 2 vezes o deslocamento estático.
    let find = |list: &Value, key: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|d| d[key] == tip.to_string())
            .unwrap()
            .clone()
    };
    let still = find(&result["cases"][0]["displacements"], "node")["translation_m"][2]
        .as_f64()
        .unwrap();
    let history = &answer["histories"][0];
    assert_eq!(history["static_correction"], true);
    let peak = find(&history["nodes"], "node")["minimum"][2]["value"]
        .as_f64()
        .unwrap();
    let ratio = peak / still;
    assert!((1.9..=2.0).contains(&ratio), "{ratio}");
    let options: prumo_app::LinearAnalysisOptions = serde_json::from_value(json!({
        "formulation":"euler_bernoulli","modal":modal(json!({"segments_per_member":32})),"dynamic":dynamic}))
    .unwrap();
    let direct = calculation(&path)
        .run_linear_analysis(
            host.read().unwrap().revision,
            options,
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(direct.result.unwrap().dynamic).unwrap(),
        *answer
    );
    // Sem modos, a resposta dinâmica é recusada antes do cálculo.
    let revision = host.read().unwrap().revision;
    let refused = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"dynamic":dynamic}),
    )
    .await;
    assert_eq!(refused["status"], "refused_by_translation");
    assert!(
        refused["translation_issues"]
            .to_string()
            .contains("dynamic_requires_modes")
    );
    client.cancel().await.unwrap();
}

const PI_2: f64 = std::f64::consts::PI;
