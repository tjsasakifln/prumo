//! Painel "Análise não linear física" (PRU-027). As hipóteses (leis, seções
//! de fibras, barras e molas) e as trajetórias são escritas no mesmo JSON
//! aceito pela CLI e pelo MCP; o hospedeiro executa o mesmo serviço.
use crate::UiAction;
use egui::{Color32, RichText};
use prumo_domain::mechanics::MechanicsEdit;
use prumo_domain::model::ModelEdit;
use prumo_domain::{Command, Project};
use serde_json::Value;

/// Pedido emitido pelo painel. As opções seguem `NonlinearAnalysisOptions`;
/// o hospedeiro as decodifica e o serviço confere os limites.
#[derive(Clone, Debug, PartialEq)]
pub struct NonlinearRequest {
    pub expected_revision: u64,
    pub options: Value,
}

pub struct NonlinearPanel {
    pub running: bool,
    /// Relatório do serviço (`NonlinearAnalysisReport`) em JSON.
    pub report: Option<Value>,
    /// Falso quando uma lei, seção, mola, apoio, ação ou o modelo mudou.
    pub current: bool,
    /// Comando de `edit_mechanics` (put_constitutive_law, put_fiber_section,
    /// put_nonlinear_member, put_nonlinear_spring, remove).
    pub command: String,
    /// Opções da análise: trajetórias, estudos de seção e critérios.
    pub options: String,
    pub message: String,
}

pub const OPTIONS_TEMPLATE: &str = r#"{
  "paths": [
    {"id": "combinacao", "stages": [
      {"id": "carga", "loads": [{"factor": 1.0}], "increments": 10, "control": {"kind": "load"}}
    ]}
  ]
}"#;

impl Default for NonlinearPanel {
    fn default() -> Self {
        Self {
            running: false,
            report: None,
            current: false,
            command: String::new(),
            options: OPTIONS_TEMPLATE.into(),
            message: String::new(),
        }
    }
}

fn status_text(status: &str) -> &'static str {
    match status {
        "solved" => {
            "Todas as trajetórias convergiram. Confira a dependência de trajetória, os estados e os diagnósticos."
        }
        "not_converged" => {
            "Não convergido: nenhum estado final foi aceito. Veja a trajetória, a etapa e o diagnóstico."
        }
        "outside_domain" => {
            "Estado fora do domínio declarado de uma lei: nenhum resultado foi aceito."
        }
        "unstable" => {
            "Instável: a rigidez tangente no estado convergido tem pivôs negativos (ramo descendente sob controle de carga). Nenhum resultado foi aceito."
        }
        "refused_by_translation" => "Modelo recusado antes do cálculo. Veja os motivos abaixo.",
        "refused" => "O motor recusou a entrada. Veja os diagnósticos.",
        "singular_mechanism" => "Mecanismo: nenhum resultado foi aceito.",
        "limit_exceeded" => "O pedido excede os limites do motor.",
        "cancelled" => "Análise cancelada.",
        _ => "Estado desconhecido.",
    }
}

impl NonlinearPanel {
    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Análise não linear física", |ui| {
            ui.label("Barras por fibras e molas com leis constitutivas declaradas, Newton-Raphson com controle de carga ou de deslocamento. Cada trajetória parte do estado virgem; combinações não são superpostas. Em qualificação: não dimensiona, não aplica coeficientes normativos e não libera emissão.");
            let label = ui.label("Hipótese (comando edit_mechanics em JSON):");
            ui.add(
                egui::TextEdit::multiline(&mut self.command)
                    .desired_rows(4)
                    .code_editor(),
            )
            .labelled_by(label.id);
            if ui.button("Aplicar hipótese não linear").clicked() {
                // Via Value: o enum com etiqueta interna não lê números direto do texto
                // com a precisão arbitrária do serde_json habilitada no workspace.
                match serde_json::from_str::<Value>(&self.command)
                    .and_then(serde_json::from_value::<MechanicsEdit>)
                {
                    Ok(command) => {
                        self.message.clear();
                        actions.push(UiAction::command(Command::EditModel {
                            expected_revision: project.revision,
                            edit: ModelEdit::EditMechanics { command },
                        }));
                    }
                    Err(error) => self.message = format!("Comando inválido: {error}"),
                }
            }
            let label = ui.label("Trajetórias, estudos de seção e critérios (JSON):");
            ui.add(
                egui::TextEdit::multiline(&mut self.options)
                    .desired_rows(6)
                    .code_editor(),
            )
            .labelled_by(label.id);
            if !self.message.is_empty() {
                ui.colored_label(Color32::LIGHT_RED, &self.message);
            }
            if self.running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Análise não linear em execução em processo separado.");
                    if ui.button("Cancelar análise").clicked() {
                        actions.push(UiAction::CancelAnalysis);
                    }
                });
            } else if ui.button("Executar análise não linear").clicked() {
                match serde_json::from_str::<Value>(&self.options) {
                    Ok(options) if options.is_object() => {
                        self.message.clear();
                        actions.push(UiAction::RunNonlinearAnalysis(NonlinearRequest {
                            expected_revision: project.revision,
                            options,
                        }));
                    }
                    _ => self.message = "Opções inválidas: informe um objeto JSON.".into(),
                }
            }
            if let Some(report) = &self.report {
                show_report(ui, report, self.current);
            }
        });
    }
}

/// Linha do último passo aceito, só quando o resultado está resolvido e o
/// fator de carga foi publicado.
fn last_step_line(path: &Value, steps: &[Value], status: &str) -> Option<String> {
    if status != "solved" {
        return None;
    }
    let last = steps.last()?;
    let factor = last["load_factor"].as_f64()?;
    let control = last["control_value"]
        .as_f64()
        .map_or_else(String::new, |v| {
            format!(" | deslocamento de controle {v:.6e}")
        });
    Some(format!(
        "Trajetória {}: último passo aceito com fator de carga {factor:.6e}{control}",
        path["id"].as_str().unwrap_or(""),
    ))
}

fn show_report(ui: &mut egui::Ui, report: &Value, current: bool) {
    let status = report["status"].as_str().unwrap_or("desconhecido");
    ui.colored_label(
        if status == "solved" {
            Color32::LIGHT_GREEN
        } else {
            Color32::LIGHT_RED
        },
        status_text(status),
    );
    if !current {
        ui.colored_label(
            Color32::YELLOW,
            "Resultado obsoleto: uma lei, seção de fibras, mola, apoio, ação ou o modelo mudou depois do cálculo.",
        );
    }
    for issue in report["translation_issues"]
        .as_array()
        .into_iter()
        .flatten()
    {
        ui.label(
            RichText::new(format!(
                "{}: {}",
                issue["code"].as_str().unwrap_or(""),
                issue["message"].as_str().unwrap_or("")
            ))
            .color(Color32::LIGHT_RED),
        );
    }
    let result = &report["result"];
    // Contrato não linear comum (PRU-026/027): o relatório físico fica em
    // `nonlinear.physical`.
    let nl = &result["nonlinear"]["physical"];
    if !nl.is_object() {
        return;
    }
    ui.small(nl["method"].as_str().unwrap_or(""));
    ui.collapsing("Leis e parâmetros", |ui| {
        for law in nl["laws"].as_array().into_iter().flatten() {
            ui.label(format!(
                "{} ({}): {} | descarga: {} | origem: {}",
                law["law"]["id"].as_str().unwrap_or(""),
                law["law"]["quantity"].as_str().unwrap_or(""),
                law["law"]["model"],
                law["unloading_rule"].as_str().unwrap_or(""),
                law["law"]["source"].as_str().unwrap_or("")
            ));
        }
    });
    for path in nl["paths"].as_array().into_iter().flatten() {
        let steps = path["steps"].as_array().map_or(&[][..], Vec::as_slice);
        ui.label(format!(
            "Trajetória {}: {} | {} passos | {}{}",
            path["id"].as_str().unwrap_or(""),
            path["status"].as_str().unwrap_or(""),
            steps.len(),
            if path["path_dependent"] == true {
                "depende da trajetória (não superponível)"
            } else {
                "sem dependência de trajetória"
            },
            if path["load_reversal"] == true {
                ", com inversão de carga"
            } else {
                ""
            }
        ));
        // Valores principais do último passo aceito: fator de carga e, sob
        // controle de deslocamento, o deslocamento do grau controlado. Só em
        // resultado resolvido: um estado bloqueado não publica valor de
        // cálculo, nem mesmo o último λ aceito (revisão N1).
        if let Some(line) = last_step_line(path, steps, status) {
            ui.label(line);
        }
        if let Some(message) = path["failure"]["message"].as_str() {
            ui.colored_label(Color32::LIGHT_RED, message);
        }
    }
    // Rigidez à flexão tangente condensada (fissurada ou plastificada) por
    // barra: o menor valor entre os pontos de integração no estado final.
    for state in nl["states"].as_array().into_iter().flatten() {
        for member in state["members"].as_array().into_iter().flatten() {
            let weakest = member["points"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| {
                    Some((
                        p["flexural_tangent_ratio_z"].as_f64()?,
                        p["flexural_tangent_z_nm2"].as_f64()?,
                        p["x_m"].as_f64()?,
                    ))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((ratio, stiffness, x)) = weakest {
                ui.label(format!(
                    "Caso {} | barra {}: menor rigidez tangente EIz {stiffness:.6e} N·m² ({ratio:.4} da inicial) em x = {x:.4} m",
                    state["case_id"].as_str().unwrap_or(""),
                    member["member"].as_str().unwrap_or(""),
                ));
            }
        }
    }
    for study in nl["section_studies"].as_array().into_iter().flatten() {
        let points = study["points"].as_array().map_or(&[][..], Vec::as_slice);
        let id = study["id"].as_str().unwrap_or("");
        ui.label(format!(
            "Estudo {id}: {} pontos momento-curvatura ({}){}",
            points.len(),
            if study["complete"] == true {
                "completo"
            } else {
                "incompleto"
            },
            study["stopped"]
                .as_str()
                .map_or_else(String::new, |s| format!(", interrompido: {s}"))
        ));
        ui.collapsing(format!("Tabela momento-curvatura {id}"), |ui| {
            egui::Grid::new(format!("mk-{id}"))
                .striped(true)
                .show(ui, |ui| {
                    ui.label("κ (1/m)");
                    ui.label("M (N·m)");
                    ui.label("EI secante (N·m²)");
                    ui.label("EI tangente (N·m²)");
                    ui.end_row();
                    for point in points {
                        ui.label(format!(
                            "{:.6e}",
                            point["curvature_per_m"].as_f64().unwrap_or(f64::NAN)
                        ));
                        ui.label(format!(
                            "{:.6e}",
                            point["moment_nm"].as_f64().unwrap_or(f64::NAN)
                        ));
                        ui.label(
                            point["secant_stiffness_nm2"]
                                .as_f64()
                                .map_or_else(|| "-".into(), |v| format!("{v:.6e}")),
                        );
                        ui.label(format!(
                            "{:.6e}",
                            point["tangent_stiffness_nm2"].as_f64().unwrap_or(f64::NAN)
                        ));
                        ui.end_row();
                    }
                });
        });
    }
    ui.collapsing("Hipóteses do motor", |ui| {
        for text in nl["hypotheses"].as_array().into_iter().flatten() {
            ui.label(text.as_str().unwrap_or(""));
        }
    });
    ui.collapsing("Diagnósticos da análise não linear", |ui| {
        for diagnostic in result["diagnostics"].as_array().into_iter().flatten() {
            ui.label(format!(
                "[{}] {}: {}",
                diagnostic["severity"].as_str().unwrap_or(""),
                diagnostic["code"].as_str().unwrap_or(""),
                diagnostic["message"].as_str().unwrap_or("")
            ));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::last_step_line;
    use serde_json::json;

    #[test]
    fn blocked_result_never_shows_the_last_load_factor() {
        let path = json!({"id":"p"});
        let steps = vec![json!({"load_factor":0.8125,"control_value":0.01})];
        assert!(
            last_step_line(&path, &steps, "solved")
                .is_some_and(|l| l.contains("8.125000e-1") && l.contains("1.000000e-2"))
        );
        for status in ["not_converged", "unstable", "outside_domain", "cancelled"] {
            assert_eq!(last_step_line(&path, &steps, status), None, "{status}");
        }
        let cleared = vec![json!({"load_factor":null,"control_value":null})];
        assert_eq!(last_step_line(&path, &cleared, "solved"), None);
    }
}
