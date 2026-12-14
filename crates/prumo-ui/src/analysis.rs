//! Painel "Análise linear" (PRU-021/022/024). Executa pelo serviço do
//! hospedeiro em segundo plano; mostra estado, equilíbrio, condicionamento,
//! vínculos, diafragmas, condensação e diagnósticos.
use crate::UiAction;
use egui::{Color32, RichText};
use prumo_domain::Project;
use serde_json::Value;

/// Pedido emitido pelo painel: revisão exibida e formulação escolhida.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalysisRequest {
    pub expected_revision: u64,
    pub timoshenko: bool,
    pub justification: Option<String>,
    /// Nós internos de um subsistema a condensar (vazio: sem condensação).
    pub condensed_nodes: Vec<uuid::Uuid>,
}

#[derive(Default)]
pub struct AnalysisPanel {
    pub running: bool,
    /// Relatório do serviço (`LinearAnalysisReport`) em JSON.
    pub report: Option<Value>,
    /// Falso quando o modelo mudou depois do cálculo.
    pub current: bool,
    pub timoshenko: bool,
    pub justification: String,
    /// Nomes dos nós a condensar, separados por vírgula.
    pub condensed: String,
    pub message: String,
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64()
}

impl AnalysisPanel {
    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Análise linear", |ui| {
            ui.label("Análise estática linear de pórticos e treliças, num processo separado, com a soma das ações nodais como caso único. Em qualificação: não dimensiona, não verifica normas e não libera emissão.");
            ui.horizontal(|ui| {
                ui.label("Formulação");
                ui.radio_value(&mut self.timoshenko, false, "Euler-Bernoulli");
                ui.radio_value(&mut self.timoshenko, true, "Timoshenko");
            });
            ui.horizontal(|ui| {
                let label = ui.label("Justificativa (opcional)");
                ui.text_edit_singleline(&mut self.justification)
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Nós a condensar (nomes separados por vírgula, opcional)");
                ui.text_edit_singleline(&mut self.condensed)
                    .labelled_by(label.id);
            });
            if !self.message.is_empty() {
                ui.colored_label(Color32::LIGHT_RED, &self.message);
            }
            if self.running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Análise em execução em processo separado.");
                    if ui.button("Cancelar análise").clicked() {
                        actions.push(UiAction::CancelAnalysis);
                    }
                });
            } else if ui.button("Executar análise linear").clicked() {
                let justification = self.justification.trim();
                match condensed_nodes(project, &self.condensed) {
                    Ok(condensed_nodes) => {
                        self.message.clear();
                        actions.push(UiAction::RunAnalysis(AnalysisRequest {
                            expected_revision: project.revision,
                            timoshenko: self.timoshenko,
                            justification: (!justification.is_empty()).then(|| justification.to_owned()),
                            condensed_nodes,
                        }));
                    }
                    Err(message) => self.message = message,
                }
            }
            let Some(report) = &self.report else {
                return;
            };
            let status = report["status"].as_str().unwrap_or("desconhecido");
            let solved = status == "solved";
            ui.colored_label(
                if solved { Color32::LIGHT_GREEN } else { Color32::LIGHT_RED },
                match status {
                    "solved" => "Resolvido. Confira equilíbrio, condicionamento e diagnósticos.",
                    "refused_by_translation" => "Modelo recusado antes do cálculo. Veja os motivos abaixo.",
                    "singular_mechanism" => "Mecanismo: a matriz de rigidez é singular. Nenhum resultado foi aceito.",
                    "ill_conditioned" => "Sistema mal condicionado. Nenhum resultado foi aceito.",
                    "refused" => "O motor recusou a entrada. Veja os diagnósticos.",
                    "limit_exceeded" => "O modelo excede os limites do motor.",
                    "cancelled" => "Análise cancelada.",
                    _ => "Estado desconhecido.",
                },
            );
            if !self.current {
                ui.colored_label(
                    Color32::YELLOW,
                    "Resultado obsoleto: o modelo, o material, a seção, um apoio ou uma ação mudou depois do cálculo.",
                );
            }
            ui.label(format!(
                "Revisão {} | Snapshot {}",
                report["project_revision"],
                report["snapshot_sha256"].as_str().unwrap_or("")
            ));
            if let Some(note) = report["record_note"].as_str() {
                ui.small(note);
            }
            for issue in report["translation_issues"].as_array().into_iter().flatten() {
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
            if result.is_null() {
                return;
            }
            ui.label(format!(
                "Motor: {} {} | Graus livres: {} | Condicionamento estimado: {}",
                result["engine"]["name"].as_str().unwrap_or(""),
                result["engine"]["version"].as_str().unwrap_or(""),
                result["dofs"]["free"],
                number(&result["condition_estimate"])
                    .map_or_else(|| "não calculado".into(), |value| format!("{value:.3e}"))
            ));
            let coupling = &result["coupling"];
            if coupling.is_object() {
                ui.label(format!(
                    "Vínculos: {} graus dependentes eliminados por transformação exata (sem penalidade).",
                    coupling["dependent_dofs"]
                ));
                for diaphragm in coupling["diaphragms"].as_array().into_iter().flatten() {
                    let point = |v: &Value| match (number(&v[0]), number(&v[1])) {
                        (Some(x), Some(y)) => format!("({x:.3}; {y:.3}) m"),
                        _ => "não disponível".into(),
                    };
                    let check = &diaphragm["in_plane_check"];
                    ui.label(format!(
                        "Diafragma {} ({}): centro geométrico {}, centro de massa {}, centro de rigidez {}, excentricidade {}. Critério de uso: {}",
                        diaphragm["id"].as_str().unwrap_or(""),
                        diaphragm["kind"].as_str().unwrap_or(""),
                        point(&diaphragm["geometric_centre_m"]),
                        point(&diaphragm["mass_centre_m"]),
                        point(&diaphragm["rigidity_centre_m"]),
                        point(&diaphragm["eccentricity_m"]),
                        if check.is_object() {
                            format!(
                                "razão de deformação no plano {:.3e} (X) e {:.3e} (Y), limite {}; {}",
                                number(&check["deformation_ratio_x"]).unwrap_or(f64::NAN),
                                number(&check["deformation_ratio_y"]).unwrap_or(f64::NAN),
                                check["max_deformation_ratio"],
                                if check["passed"] == true { "atendido" } else { "não atendido, veja os avisos" }
                            )
                        } else {
                            "não conferido".into()
                        }
                    ));
                }
                for sub in coupling["substructures"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "Subsistema {} condensado: {} equações internas, {} de contorno; internos recuperados.",
                        sub["id"].as_str().unwrap_or(""),
                        sub["internal_equations"],
                        sub["boundary"].as_array().map_or(0, Vec::len)
                    ));
                }
            }
            for case in result["cases"].as_array().into_iter().flatten() {
                if let Some(energy) = number(&case["strain_energy_j"]) {
                    ui.label(format!(
                        "Caso {}: energia de deformação {energy:.6e} J{}",
                        case["id"].as_str().unwrap_or(""),
                        number(&case["condensed_work_j"]).map_or_else(String::new, |w| format!(", trabalho no sistema condensado {w:.6e} J"))
                    ));
                }
                let equilibrium = &case["equilibrium"];
                ui.label(format!(
                    "Caso {}: erro relativo de forças {:.2e}, de momentos {:.2e} ({})",
                    case["id"].as_str().unwrap_or(""),
                    number(&equilibrium["relative_force_error"]).unwrap_or(f64::NAN),
                    number(&equilibrium["relative_moment_error"]).unwrap_or(f64::NAN),
                    if equilibrium["passed"] == true { "equilíbrio conferido" } else { "equilíbrio não conferido" }
                ));
                ui.collapsing(format!("Deslocamentos do caso {}", case["id"].as_str().unwrap_or("")), |ui| {
                    for item in case["displacements"].as_array().into_iter().flatten() {
                        let name = node_name(project, item["node"].as_str().unwrap_or(""));
                        let t = &item["translation_m"];
                        if t.is_array() {
                            ui.label(format!(
                                "{name}: ux {:.4e} m, uy {:.4e} m, uz {:.4e} m",
                                number(&t[0]).unwrap_or(f64::NAN),
                                number(&t[1]).unwrap_or(f64::NAN),
                                number(&t[2]).unwrap_or(f64::NAN)
                            ));
                        }
                    }
                });
                ui.collapsing(format!("Reações do caso {}", case["id"].as_str().unwrap_or("")), |ui| {
                    for item in case["reactions"].as_array().into_iter().flatten() {
                        let name = node_name(project, item["node"].as_str().unwrap_or(""));
                        let f = &item["force_n"];
                        ui.label(format!(
                            "{name}: Fx {:.4e} N, Fy {:.4e} N, Fz {:.4e} N",
                            number(&f[0]).unwrap_or(f64::NAN),
                            number(&f[1]).unwrap_or(f64::NAN),
                            number(&f[2]).unwrap_or(f64::NAN)
                        ));
                    }
                });
            }
            ui.collapsing("Diagnósticos do motor", |ui| {
                for diagnostic in result["diagnostics"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "[{}] {}: {}",
                        diagnostic["severity"].as_str().unwrap_or(""),
                        diagnostic["code"].as_str().unwrap_or(""),
                        diagnostic["message"].as_str().unwrap_or("")
                    ));
                }
            });
        });
    }
}

/// Resolve os nomes digitados para identidades de nós analíticos.
fn condensed_nodes(project: &Project, text: &str) -> Result<Vec<uuid::Uuid>, String> {
    let mut ids = Vec::new();
    for name in text.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let node = project
            .model
            .analytical_nodes
            .iter()
            .find(|node| node.name == name)
            .ok_or_else(|| format!("Nó '{name}' não encontrado para condensação."))?;
        ids.push(node.id);
    }
    Ok(ids)
}

fn node_name(project: &Project, id: &str) -> String {
    project
        .model
        .analytical_nodes
        .iter()
        .find(|node| node.id.to_string() == id)
        .map_or_else(|| id.to_owned(), |node| node.name.clone())
}
