//! Painel "Análise linear" (PRU-021/022/023/024/025/026). Executa pelo
//! serviço do hospedeiro em segundo plano; mostra estado, equilíbrio,
//! condicionamento, diagnósticos, malha de cascas, pontos singulares, estudo
//! de malha, vínculos, diafragmas, condensação, ações transferidas e livro de
//! balanço de cargas (PRU-025) e a segunda ordem com flambagem elástica,
//! imperfeições e conjunto ativo (PRU-026).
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
    /// Tamanho-alvo da malha das superfícies (m); `None` = automático.
    pub mesh_size_m: Option<f64>,
    /// Refinamentos uniformes aninhados (0 a 3).
    pub refinement_level: u32,
    /// Verdadeiro: estudo de convergência com três malhas aninhadas.
    pub mesh_study: bool,
    /// Verdadeiro: barras de apoio ligadas à malha pela seção (PRU-024).
    pub section_connection: bool,
    /// Segunda ordem (PRU-026); `None` = análise linear.
    pub second_order: Option<SecondOrderRequest>,
    /// Análise modal (PRU-028); `None` = sem modos.
    pub modal: Option<ModalRequest>,
    /// Resposta dinâmica (contrato `DynamicSettings` do serviço, PRU-029).
    pub dynamic: Option<Value>,
    /// Ações transferidas (contrato `LoadModelOptions` do serviço, PRU-025).
    pub loads: Value,
}

/// Escolhas modais do painel, convertidas pelo hospedeiro no mesmo pedido
/// do serviço usado pelo MCP.
#[derive(Clone, Debug, PartialEq)]
pub struct ModalRequest {
    pub modes: u32,
    pub lumped: bool,
    pub segments_per_member: u32,
    pub max_iterations: u32,
    /// Massas nodais isotrópicas em translação: (nó, kg, fonte, justificativa).
    pub nodal_masses: Vec<NodalMassRequest>,
    /// Massa própria pela densidade do material.
    pub material_density: bool,
    /// Direções do critério de participação (X, Y, Z).
    pub directions: [bool; 3],
    pub minimum_ratio: f64,
    pub source: String,
    pub justification: String,
    /// Ações nodais como massa: natureza (`permanent` ou `variable`) e fator.
    pub actions: Option<ActionsMassRequest>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodalMassRequest {
    pub node_id: uuid::Uuid,
    pub kg: f64,
    pub source: String,
    pub justification: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActionsMassRequest {
    pub nature: &'static str,
    pub factor: f64,
    /// Declaração de que as ações não contêm peso próprio.
    pub excludes_self_weight: bool,
    pub source: String,
    pub justification: String,
}

/// Ações como massa oferecidas no painel: (valor do contrato, rótulo).
pub const ACTIONS_MASS_CHOICES: [(&str, &str); 3] = [
    ("", "Não"),
    ("permanent", "Permanentes (fator 1)"),
    ("variable", "Variáveis (fator declarado)"),
];

/// Escolhas de segunda ordem do painel, convertidas pelo hospedeiro.
#[derive(Clone, Debug, PartialEq)]
pub struct SecondOrderRequest {
    /// `first_order`, `p_delta` ou `corotational`.
    pub formulation: &'static str,
    pub segments_per_member: u32,
    pub load_steps: u32,
    /// Flambagem elástica como diagnóstico.
    pub buckling: bool,
    /// Desaprumo global: direção horizontal unitária e razão (rad).
    pub sway: Option<SwayRequest>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SwayRequest {
    pub direction: [f64; 3],
    pub ratio: f64,
    pub source: String,
    pub justification: String,
}

/// Formulações oferecidas no painel: (valor do contrato, rótulo).
pub const SECOND_ORDER_CHOICES: [(&str, &str); 4] = [
    ("", "Desligada (linear)"),
    ("first_order", "Primeira ordem com conjunto ativo"),
    ("p_delta", "P-Δ"),
    ("corotational", "Corotacional"),
];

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
    /// Texto do tamanho de malha (m); vazio = automático.
    pub mesh_size: String,
    pub refinement_level: u32,
    pub section_connection: bool,
    /// Último estudo de malha (`MeshStudyReport`) em JSON.
    pub study: Option<Value>,
    pub study_current: bool,
    /// Valor do contrato da formulação de segunda ordem ("" = desligada).
    pub second_order: &'static str,
    pub buckling: bool,
    /// Textos dos inteiros e do desaprumo (vazios = padrão ou nenhum).
    pub segments: String,
    pub load_steps: String,
    pub sway_ratio: String,
    /// Falso: +X; verdadeiro: +Y.
    pub sway_along_y: bool,
    pub sway_source: String,
    pub sway_justification: String,
    /// Análise modal ligada.
    pub modal: bool,
    pub modal_modes: String,
    pub modal_lumped: bool,
    pub modal_segments: String,
    /// Verdadeiro: sem massa própria pela densidade do material.
    pub modal_without_density: bool,
    pub modal_directions: [bool; 3],
    pub modal_ratio: String,
    pub modal_source: String,
    pub modal_justification: String,
    pub modal_actions: &'static str,
    pub modal_factor: String,
    pub modal_actions_source: String,
    pub modal_actions_justification: String,
    pub modal_excludes_self_weight: bool,
    pub modal_iterations: String,
    /// Espectros e históricos em JSON; vazio não calcula resposta dinâmica.
    pub dynamic: String,
    /// Massas nodais: "nó: kg; nó: kg".
    pub modal_nodal: String,
    pub modal_nodal_source: String,
    pub modal_nodal_justification: String,
    /// Peso próprio automático pela densidade do material.
    pub self_weight: bool,
    /// Sobrecarga uniforme (kPa) nas lajes analíticas horizontais (normal
    /// paralela à gravidade); vazio = nenhuma.
    pub live_load: String,
    /// Ações a rastrear até os apoios, separadas por vírgula.
    pub trace: String,
    /// Lajes distribuídas por área tributária (nomes separados por vírgula).
    pub tributary: String,
    /// Ações adicionais no contrato `loads` do serviço (JSON): cargas de
    /// linha, pontuais, de parede e de área por região.
    pub extra_loads: String,
}

fn parse_count(text: &str, default: u32, max: u32) -> Result<u32, ()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(default);
    }
    match text.parse::<u32>() {
        Ok(value) if (1..=max).contains(&value) => Ok(value),
        _ => Err(()),
    }
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64()
}

impl AnalysisPanel {
    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Análise linear", |ui| {
            ui.label("Análise estática linear de pórticos, treliças e cascas, num processo separado: caso 'acoes' (ações nodais) e casos das ações transferidas (peso próprio, sobrecarga, rastreios). Em qualificação: não dimensiona, não verifica normas e não libera emissão.");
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
            ui.horizontal(|ui| {
                let label = ui.label("Tamanho da malha das superfícies (m, vazio = automático)");
                ui.text_edit_singleline(&mut self.mesh_size)
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                ui.label("Refinamento uniforme");
                for level in 0..=3 {
                    ui.radio_value(&mut self.refinement_level, level, format!("nível {level}"));
                }
            });
            ui.checkbox(
                &mut self.section_connection,
                "Ligar barras de apoio às cascas pela seção (vínculos rígidos)",
            );
            ui.separator();
            ui.label("Ações transferidas pelos elementos analíticos (nunca direto aos apoios).");
            ui.checkbox(
                &mut self.self_weight,
                "Peso próprio automático (densidade do material do projeto, g = 9,80665 m/s²)",
            );
            ui.horizontal(|ui| {
                let label = ui.label("Sobrecarga nas lajes horizontais (kPa, vazio = nenhuma)");
                ui.text_edit_singleline(&mut self.live_load).labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Lajes por área tributária (nomes separados por vírgula)");
                ui.text_edit_singleline(&mut self.tributary).labelled_by(label.id);
            });
            ui.vertical(|ui| {
                let label = ui.label("Ações adicionais (JSON do contrato loads: line_loads, point_loads, wall_loads, area_loads com region)");
                ui.add(egui::TextEdit::multiline(&mut self.extra_loads).desired_rows(4))
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Rastrear ações (identificadores separados por vírgula)");
                ui.text_edit_singleline(&mut self.trace).labelled_by(label.id);
            });
            let loads = loads_request(
                project,
                self.self_weight,
                &self.live_load,
                &self.trace,
                &self.tributary,
                &self.extra_loads,
            );
            if let Err(message) = &loads {
                ui.colored_label(Color32::LIGHT_RED, message);
            }
            let size = self.mesh_size.trim().replace(',', ".");
            let mesh_size_m = if size.is_empty() {
                Ok(None)
            } else {
                match size.parse::<f64>() {
                    Ok(value) if value.is_finite() && value > 0.0 => Ok(Some(value)),
                    _ => Err(()),
                }
            };
            if mesh_size_m.is_err() {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    "Tamanho de malha inválido: informe um número positivo em metros.",
                );
            }
            let second_order = self.second_order_controls(ui);
            let modal = self.modal_controls(ui, project);
            let dynamic = self.dynamic_controls(ui);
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
            } else if let (Ok(mesh_size_m), Ok(second_order), Ok(modal), Ok(dynamic), Ok(loads)) =
                (mesh_size_m, second_order, modal, dynamic, loads)
            {
                let justification = self.justification.trim();
                let request = |mesh_study, condensed_nodes: Vec<uuid::Uuid>| AnalysisRequest {
                    expected_revision: project.revision,
                    timoshenko: self.timoshenko,
                    justification: (!justification.is_empty()).then(|| justification.to_owned()),
                    mesh_size_m,
                    refinement_level: self.refinement_level,
                    mesh_study,
                    second_order: second_order.clone(),
                    modal: modal.clone(),
                    dynamic: dynamic.clone(),
                    condensed_nodes,
                    section_connection: self.section_connection,
                    loads: loads.clone(),
                };
                let condensed = condensed_nodes(project, &self.condensed);
                let mut clicked = None;
                ui.horizontal(|ui| {
                    let label = if modal.is_some() {
                        "Executar análise modal"
                    } else if second_order.is_some() {
                        "Executar análise de segunda ordem"
                    } else {
                        "Executar análise linear"
                    };
                    if ui.button(label).clicked() {
                        clicked = Some(false);
                    }
                    if ui.button("Estudo de malha").clicked() {
                        clicked = Some(true);
                    }
                });
                if let Some(mesh_study) = clicked {
                    match condensed {
                        Ok(condensed_nodes) => {
                            self.message.clear();
                            actions.push(UiAction::RunAnalysis(Box::new(request(mesh_study, condensed_nodes))));
                        }
                        Err(message) => self.message = message,
                    }
                }
            }
            if let Some(study) = &self.study {
                show_study(ui, study, self.study_current);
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
                    "not_converged" => "Não convergiu: nenhum resultado final foi aceito. Veja o caminho de carga e os diagnósticos.",
                    "unstable" => "Instável: carga acima da crítica elástica ou perda de estabilidade no caminho. Nenhum resultado foi aceito.",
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
            for warning in report["translation_warnings"].as_array().into_iter().flatten() {
                ui.colored_label(
                    Color32::YELLOW,
                    format!(
                        "Aviso {}: {}",
                        warning["code"].as_str().unwrap_or(""),
                        warning["message"].as_str().unwrap_or("")
                    ),
                );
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
                    for distortion in diaphragm["in_plane_distortion"].as_array().into_iter().flatten() {
                        ui.label(format!(
                            "Diafragma {}, caso {}: distorção no plano {:.3} (afastamento {:.3e} m do melhor movimento rígido, deslocamento máx. {:.3e} m).",
                            diaphragm["id"].as_str().unwrap_or(""),
                            distortion["case"].as_str().unwrap_or(""),
                            number(&distortion["ratio"]).unwrap_or(f64::NAN),
                            number(&distortion["max_deviation_from_rigid_m"]).unwrap_or(f64::NAN),
                            number(&distortion["max_in_plane_displacement_m"]).unwrap_or(f64::NAN),
                        ));
                    }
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
            show_shells(ui, report, result);
            show_second_order(ui, project, result);
            show_modal(ui, project, result);
            show_dynamic(ui, result);
            show_ledger(ui, project, &report["load_balance"], self.current);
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

impl AnalysisPanel {
    /// Controles de segunda ordem; `Err` quando um texto é inválido.
    fn second_order_controls(
        &mut self,
        ui: &mut egui::Ui,
    ) -> Result<Option<SecondOrderRequest>, ()> {
        ui.label(RichText::new("Segunda ordem e estabilidade").strong());
        ui.horizontal_wrapped(|ui| {
            for (value, label) in SECOND_ORDER_CHOICES {
                ui.radio_value(&mut self.second_order, value, label);
            }
        });
        if self.second_order.is_empty() {
            return Ok(None);
        }
        ui.checkbox(
            &mut self.buckling,
            "Flambagem elástica (diagnóstico, nunca resistência)",
        );
        ui.horizontal(|ui| {
            let label = ui.label("Subelementos por barra (vazio = 4)");
            ui.text_edit_singleline(&mut self.segments)
                .labelled_by(label.id);
        });
        ui.horizontal(|ui| {
            let label = ui.label("Incrementos de carga (vazio = 1)");
            ui.text_edit_singleline(&mut self.load_steps)
                .labelled_by(label.id);
        });
        ui.horizontal(|ui| {
            let label = ui.label("Desaprumo global (rad, vazio = nenhum)");
            ui.text_edit_singleline(&mut self.sway_ratio)
                .labelled_by(label.id);
            ui.radio_value(&mut self.sway_along_y, false, "+X");
            ui.radio_value(&mut self.sway_along_y, true, "+Y");
        });
        ui.horizontal(|ui| {
            let label = ui.label("Origem do desaprumo");
            ui.text_edit_singleline(&mut self.sway_source)
                .labelled_by(label.id);
        });
        ui.horizontal(|ui| {
            let label = ui.label("Justificativa do desaprumo");
            ui.text_edit_singleline(&mut self.sway_justification)
                .labelled_by(label.id);
        });
        let segments = parse_count(&self.segments, 4, 200);
        let steps = parse_count(&self.load_steps, 1, 1000);
        let ratio_text = self.sway_ratio.trim().replace(',', ".");
        let sway = if ratio_text.is_empty() {
            Ok(None)
        } else {
            match ratio_text.parse::<f64>() {
                Ok(ratio)
                    if ratio.is_finite()
                        && ratio != 0.0
                        && !self.sway_source.trim().is_empty()
                        && !self.sway_justification.trim().is_empty() =>
                {
                    Ok(Some(SwayRequest {
                        direction: if self.sway_along_y {
                            [0.0, 1.0, 0.0]
                        } else {
                            [1.0, 0.0, 0.0]
                        },
                        ratio,
                        source: self.sway_source.trim().to_owned(),
                        justification: self.sway_justification.trim().to_owned(),
                    }))
                }
                _ => Err(()),
            }
        };
        match (segments, steps, sway) {
            (Ok(segments_per_member), Ok(load_steps), Ok(sway)) => Ok(Some(SecondOrderRequest {
                formulation: self.second_order,
                segments_per_member,
                load_steps,
                buckling: self.buckling,
                sway,
            })),
            _ => {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    "Segunda ordem: subelementos de 1 a 200, incrementos de 1 a 1000 e desaprumo numérico não nulo com origem e justificativa.",
                );
                Err(())
            }
        }
    }
}

impl AnalysisPanel {
    /// Espectros e históricos no mesmo JSON do MCP; só com a análise modal.
    fn dynamic_controls(&mut self, ui: &mut egui::Ui) -> Result<Option<Value>, ()> {
        if !self.modal {
            return Ok(None);
        }
        let label = ui.label("Resposta dinâmica (JSON de `dynamic`: damping, spectra, histories; vazio não calcula):");
        ui.add(
            egui::TextEdit::multiline(&mut self.dynamic)
                .desired_rows(2)
                .code_editor(),
        )
        .labelled_by(label.id);
        if self.dynamic.trim().is_empty() {
            return Ok(None);
        }
        match serde_json::from_str::<Value>(&self.dynamic) {
            Ok(value) if value.is_object() => Ok(Some(value)),
            _ => {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    "Resposta dinâmica inválida: informe um objeto JSON com amortecimento, espectros ou históricos e a origem de cada um.",
                );
                Err(())
            }
        }
    }

    /// Controles da análise modal; `Err` quando um texto é inválido.
    fn modal_controls(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
    ) -> Result<Option<ModalRequest>, ()> {
        ui.label(RichText::new("Modos próprios e participação modal").strong());
        ui.checkbox(&mut self.modal, "Calcular modos próprios");
        if !self.modal {
            return Ok(None);
        }
        ui.horizontal(|ui| {
            let label = ui.label("Modos (vazio = 6)");
            ui.text_edit_singleline(&mut self.modal_modes)
                .labelled_by(label.id);
        });
        ui.horizontal(|ui| {
            ui.label("Matriz de massa");
            ui.radio_value(&mut self.modal_lumped, false, "Consistente");
            ui.radio_value(&mut self.modal_lumped, true, "Concentrada");
        });
        ui.horizontal(|ui| {
            let label = ui.label("Subelementos por barra (vazio = 4)");
            ui.text_edit_singleline(&mut self.modal_segments)
                .labelled_by(label.id);
        });
        ui.horizontal(|ui| {
            let label = ui.label("Iterações (vazio = 300)");
            ui.text_edit_singleline(&mut self.modal_iterations)
                .labelled_by(label.id);
        });
        ui.checkbox(
            &mut self.modal_without_density,
            "Sem massa própria (peso próprio dos materiais / g)",
        );
        ui.horizontal(|ui| {
            let label = ui.label("Massas nodais (nó: kg, separadas por ponto e vírgula)");
            ui.text_edit_singleline(&mut self.modal_nodal)
                .labelled_by(label.id);
        });
        if !self.modal_nodal.trim().is_empty() {
            ui.horizontal(|ui| {
                let label = ui.label("Origem das massas nodais");
                ui.text_edit_singleline(&mut self.modal_nodal_source)
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Justificativa das massas nodais");
                ui.text_edit_singleline(&mut self.modal_nodal_justification)
                    .labelled_by(label.id);
            });
        }
        ui.horizontal(|ui| {
            ui.label("Ações nodais como massa");
            for (value, label) in ACTIONS_MASS_CHOICES {
                ui.radio_value(&mut self.modal_actions, value, label);
            }
        });
        if !self.modal_actions.is_empty() {
            ui.horizontal(|ui| {
                let label = ui.label("Fator das ações (0 a 1)");
                ui.text_edit_singleline(&mut self.modal_factor)
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Origem do fator");
                ui.text_edit_singleline(&mut self.modal_actions_source)
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Justificativa do fator");
                ui.text_edit_singleline(&mut self.modal_actions_justification)
                    .labelled_by(label.id);
            });
            ui.checkbox(
                &mut self.modal_excludes_self_weight,
                "Declaro que as ações não contêm peso próprio",
            );
        }
        ui.horizontal(|ui| {
            ui.label("Critério de participação nas direções");
            for (k, axis) in ["X", "Y", "Z"].iter().enumerate() {
                ui.checkbox(&mut self.modal_directions[k], format!("Direção {axis}"));
            }
        });
        ui.horizontal(|ui| {
            let label = ui.label("Razão mínima de massa efetiva (0 a 1)");
            ui.text_edit_singleline(&mut self.modal_ratio)
                .labelled_by(label.id);
        });
        ui.horizontal(|ui| {
            let label = ui.label("Origem do critério");
            ui.text_edit_singleline(&mut self.modal_source)
                .labelled_by(label.id);
        });
        ui.horizontal(|ui| {
            let label = ui.label("Justificativa do critério");
            ui.text_edit_singleline(&mut self.modal_justification)
                .labelled_by(label.id);
        });
        let ratio = |text: &str| {
            text.trim()
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|r| r.is_finite() && *r > 0.0 && *r <= 1.0)
        };
        let modes = parse_count(&self.modal_modes, 6, 100);
        let iterations = parse_count(&self.modal_iterations, 300, 1000);
        let nodal = nodal_masses(
            project,
            &self.modal_nodal,
            self.modal_nodal_source.trim(),
            self.modal_nodal_justification.trim(),
        );
        if let Err(message) = &nodal {
            ui.colored_label(Color32::LIGHT_RED, message);
        }
        let segments = parse_count(&self.modal_segments, 4, 200);
        let minimum_ratio = ratio(&self.modal_ratio);
        let actions = match self.modal_actions {
            "" => Ok(None),
            nature => {
                let factor = if nature == "permanent" && self.modal_factor.trim().is_empty() {
                    Some(1.0)
                } else {
                    ratio(&self.modal_factor)
                };
                match factor {
                    Some(factor)
                        if !self.modal_actions_source.trim().is_empty()
                            && !self.modal_actions_justification.trim().is_empty() =>
                    {
                        Ok(Some(ActionsMassRequest {
                            nature,
                            factor,
                            excludes_self_weight: self.modal_excludes_self_weight,
                            source: self.modal_actions_source.trim().to_owned(),
                            justification: self.modal_actions_justification.trim().to_owned(),
                        }))
                    }
                    _ => Err(()),
                }
            }
        };
        match (modes, segments, minimum_ratio, actions, iterations, nodal) {
            (
                Ok(modes),
                Ok(segments_per_member),
                Some(minimum_ratio),
                Ok(actions),
                Ok(max_iterations),
                Ok(nodal_masses),
            ) if self.modal_directions.iter().any(|d| *d)
                && !self.modal_source.trim().is_empty()
                && !self.modal_justification.trim().is_empty() =>
            {
                Ok(Some(ModalRequest {
                    modes,
                    lumped: self.modal_lumped,
                    segments_per_member,
                    max_iterations,
                    nodal_masses,
                    material_density: !self.modal_without_density,
                    directions: self.modal_directions,
                    minimum_ratio,
                    source: self.modal_source.trim().to_owned(),
                    justification: self.modal_justification.trim().to_owned(),
                    actions,
                }))
            }
            _ => {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    "Análise modal: 1 a 100 modos, 1 a 200 subelementos, ao menos uma direção, razão mínima em (0, 1] com origem e justificativa, e fator das ações em (0, 1] com origem e justificativa. O Prumo não fornece critério nem fator normativo.",
                );
                Err(())
            }
        }
    }
}

/// Texto do motor com notação que a fonte da interface não desenha
/// (transposta, potência negativa, norma) escrito em caracteres simples.
fn plain(text: &str) -> String {
    text.replace('ᵀ', "^T")
        .replace('⁻', "^-")
        .replace('‖', "|")
        .replace('\u{304}', "")
}

/// Espectros (sem sinal nem simultaneidade) e históricos (extremos com o
/// instante) sobre os modos (PRU-029).
fn show_dynamic(ui: &mut egui::Ui, result: &Value) {
    let report = &result["dynamic"];
    if !report.is_object() {
        return;
    }
    let number = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
    ui.label(RichText::new("Resposta dinâmica").strong());
    ui.small(report["method"].as_str().unwrap_or(""));
    ui.label(format!(
        "{} modos; massa omitida em X, Y, Z: {:.4}, {:.4}, {:.4}",
        report["modes_used"],
        number(&report["omitted_mass_ratio"][0]),
        number(&report["omitted_mass_ratio"][1]),
        number(&report["omitted_mass_ratio"][2]),
    ));
    for s in report["spectra"].as_array().into_iter().flatten() {
        ui.label(format!(
            "Espectro {}: força na base ({:.4e}; {:.4e}; {:.4e}) N. Envelope sem sinal e não simultâneo.",
            s["id"].as_str().unwrap_or(""),
            number(&s["base_force_n"][0]),
            number(&s["base_force_n"][1]),
            number(&s["base_force_n"][2]),
        ));
        for m in s["modes"].as_array().into_iter().flatten() {
            ui.small(format!(
                "Modo {} em {}: T = {:.4} s, ξ = {:.4}, Sa = {:.4} m/s², força {:.4e} N",
                m["mode"],
                m["direction"].as_str().unwrap_or(""),
                number(&m["period_s"]),
                number(&m["damping_ratio"]),
                number(&m["pseudo_acceleration_m_per_s2"]),
                number(&m["base_shear_n"]),
            ));
        }
    }
    for h in report["histories"].as_array().into_iter().flatten() {
        ui.label(format!(
            "Histórico {}: {} passos de {:.5} s",
            h["id"].as_str().unwrap_or(""),
            h["steps"],
            number(&h["step_s"]),
        ));
        for (k, axis) in ["X", "Y", "Z"].iter().enumerate() {
            let f = &h["base_force"][k];
            ui.small(format!(
                "Maior força na base em {axis}: {:.4e} N em t = {:.4} s",
                number(&f["value"]),
                number(&f["time_s"]),
            ));
        }
        for n in h["nodes"].as_array().into_iter().flatten().take(20) {
            let range = |k: usize| {
                format!(
                    "{:.4e} a {:.4e}",
                    number(&n["minimum"][k]["value"]),
                    number(&n["maximum"][k]["value"])
                )
            };
            ui.small(format!(
                "Nó {}: ux {} m, uy {} m, uz {} m",
                n["node"].as_str().unwrap_or(""),
                range(0),
                range(1),
                range(2),
            ));
        }
    }
}

/// Relatório modal: massas declaradas por origem, frequências, períodos,
/// multiplicidade, participação e conferências. Um estado bloqueado não
/// mostra nenhum valor, só o diagnóstico.
fn show_modal(ui: &mut egui::Ui, project: &Project, result: &Value) {
    let report = &result["modal"];
    if report.is_null() {
        return;
    }
    ui.label(RichText::new("Análise modal").strong());
    let state = report["state"].as_str().unwrap_or("");
    let solved = result["status"] == "solved" && state == "converged";
    ui.small(format!(
        "Método: {} | matriz de massa {} | {} subelementos por barra",
        plain(report["method"].as_str().unwrap_or("")),
        report["mass_matrix"].as_str().unwrap_or(""),
        report["segments_per_member"]
    ));
    ui.collapsing("Domínio e tolerâncias do motor", |ui| {
        for line in report["domain"].as_array().into_iter().flatten() {
            ui.small(plain(line.as_str().unwrap_or("")));
        }
        ui.small(report["tolerances"].to_string());
    });
    if !solved {
        ui.colored_label(
            Color32::LIGHT_RED,
            format!(
                "Análise modal bloqueada ({}): nenhuma frequência, modo ou participação é resultado; veja os diagnósticos.",
                match state {
                    "not_converged" => "não convergiu",
                    "no_mass" => "sem massa",
                    "mechanism" => "mecanismo",
                    "limit_exceeded" => "limite excedido",
                    "cancelled" => "cancelada",
                    "refused" => "recusada",
                    "converged" => "análise bloqueada por outro motivo",
                    _ => "estado desconhecido",
                }
            ),
        );
        return;
    }
    ui.colored_label(
        Color32::LIGHT_GREEN,
        format!(
            "{} modos convergidos ({} iterações; conferência de Sturm {}).",
            report["modes"].as_array().map_or(0, Vec::len),
            report["iterations"],
            if report["sturm"]["passed"] == true {
                "aprovada"
            } else {
                "não aprovada"
            }
        ),
    );
    let mass = &report["mass"];
    let triple = |v: &Value| {
        format!(
            "X {:.4e}, Y {:.4e}, Z {:.4e}",
            number(&v[0]).unwrap_or(f64::NAN),
            number(&v[1]).unwrap_or(f64::NAN),
            number(&v[2]).unwrap_or(f64::NAN)
        )
    };
    ui.label(format!(
        "Massa declarada (kg): {} | mobilizada nos graus livres: {}",
        triple(&mass["total_kg"]),
        triple(&mass["mobilized_kg"])
    ));
    ui.collapsing("Origens de massa", |ui| {
        for source in mass["sources"].as_array().into_iter().flatten() {
            let mut detail = Vec::new();
            if let Some(nature) = source["nature"].as_str() {
                detail.push(format!(
                    "natureza {}",
                    match nature {
                        "self_weight" => "peso próprio",
                        "permanent" => "permanente",
                        "variable" => "variável",
                        other => other,
                    }
                ));
            }
            if let Some(factor) = number(&source["factor"]) {
                detail.push(format!("fator {factor}"));
            }
            if let Some(density) = number(&source["density_kg_per_m3"]) {
                detail.push(format!("densidade {density} kg/m³"));
            }
            ui.label(format!(
                "{} ({}, {}{}): {} kg | fonte: {} | {}",
                source["id"].as_str().unwrap_or(""),
                source["kind"].as_str().unwrap_or(""),
                source["target"].as_str().unwrap_or(""),
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(", {}", detail.join(", "))
                },
                triple(&source["mass_kg"]),
                source["source"].as_str().unwrap_or(""),
                source["justification"].as_str().unwrap_or("")
            ));
        }
    });
    for mode in report["modes"].as_array().into_iter().flatten() {
        let ratios = &mode["cumulative_ratio"];
        let ratio = |k: usize| {
            number(&ratios[k]).map_or_else(|| "sem massa".into(), |r| format!("{:.1}%", 100.0 * r))
        };
        ui.label(format!(
            "Modo {}: f = {:.4} Hz, T = {:.4} s, ω = {:.4} rad/s (multiplicidade {}) | participação acumulada X {}, Y {}, Z {}",
            mode["index"],
            number(&mode["frequency_hz"]).unwrap_or(f64::NAN),
            number(&mode["period_s"]).unwrap_or(f64::NAN),
            number(&mode["angular_frequency_rad_per_s"]).unwrap_or(f64::NAN),
            mode["multiplicity"],
            ratio(0),
            ratio(1),
            ratio(2)
        ));
        if let Some(node) = mode["dominant_node"].as_str() {
            ui.small(format!(
                "  nó dominante {} ({:.0}% da energia cinética modal)",
                node_name(project, node),
                100.0 * number(&mode["dominant_share"]).unwrap_or(f64::NAN)
            ));
        }
    }
    if let Some(units) = report["modes"][0]["units"].as_str() {
        ui.small(format!("Unidades e normalização: {}", plain(units)));
    }
    for direction in report["participation"].as_array().into_iter().flatten() {
        ui.label(format!(
            "Direção {}: razão de massa efetiva {} para o mínimo {} declarado: {}",
            direction["direction"].as_str().unwrap_or(""),
            number(&direction["ratio"])
                .map_or_else(|| "sem massa".into(), |r| format!("{:.1}%", 100.0 * r)),
            direction["minimum_ratio"],
            if direction["met"] == true {
                "atendido"
            } else {
                "não atendido (modos truncados)"
            }
        ));
    }
}

/// Relatório de segunda ordem: formulação, domínio, estado por caso,
/// caminho de carga, amplificação, flambagem e conjunto ativo.
fn show_second_order(ui: &mut egui::Ui, project: &Project, result: &Value) {
    let report = &result["nonlinear"];
    if report.is_null() {
        return;
    }
    ui.label(RichText::new("Segunda ordem").strong());
    ui.label(format!(
        "Formulação: {}",
        report["formulation"].as_str().unwrap_or("")
    ));
    ui.collapsing("Domínio e critérios declarados", |ui| {
        for line in report["domain"].as_array().into_iter().flatten() {
            ui.small(line.as_str().unwrap_or(""));
        }
        ui.small(report["convergence_criteria"].as_str().unwrap_or(""));
    });
    // Um caso convergido de uma análise bloqueada por outro caso não é
    // resultado: nada de amplificação, barras ou apoios é mostrado.
    let solved = result["status"] == "solved";
    if !solved {
        ui.colored_label(
            Color32::LIGHT_RED,
            "Análise bloqueada: nenhum valor de segunda ordem é resultado; só o diagnóstico é mostrado.",
        );
    }
    for case in report["cases"].as_array().into_iter().flatten() {
        let state = case["state"].as_str().unwrap_or("");
        ui.colored_label(
            if solved && state == "converged" {
                Color32::LIGHT_GREEN
            } else {
                Color32::LIGHT_RED
            },
            format!(
                "Caso {}: {} | fator de carga alcançado {:.4} | {} incrementos registrados",
                case["case"].as_str().unwrap_or(""),
                match state {
                    "converged" if solved => "convergido",
                    "converged" => "convergido, sem resultado (análise bloqueada)",
                    "not_converged" => "não convergido, sem resultado",
                    "unstable" => "instável, sem resultado",
                    "mechanism" => "mecanismo, sem resultado",
                    "outside_domain" => "fora do domínio, sem resultado",
                    "cancelled" => "cancelado",
                    _ => "estado desconhecido",
                },
                number(&case["load_factor_reached"]).unwrap_or(f64::NAN),
                case["steps"].as_array().map_or(0, Vec::len)
            ),
        );
        if !solved {
            if let Some(buckling) = case["buckling"].as_object() {
                ui.label(format!(
                    "Flambagem elástica ({}): diagnóstico do bloqueio.",
                    buckling.get("state").and_then(Value::as_str).unwrap_or("")
                ));
            }
            continue;
        }
        if let Some(amplification) = number(&case["amplification"]) {
            ui.label(format!(
                "Amplificação da maior translação: {amplification:.4}"
            ));
        }
        if let Some(buckling) = case["buckling"].as_object() {
            ui.label(format!(
                "Flambagem elástica ({}; conferência de Sturm {}): diagnóstico, não resistência; flambagem lateral com torção não coberta.",
                buckling.get("state").and_then(Value::as_str).unwrap_or(""),
                if buckling.get("sturm_check_passed") == Some(&Value::Bool(true)) { "aprovada" } else { "não aprovada" }
            ));
            for mode in buckling
                .get("modes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                ui.label(format!(
                    "  modo {}: fator crítico λ = {:.4} (multiplicidade {})",
                    mode["index"],
                    number(&mode["load_factor"]).unwrap_or(f64::NAN),
                    mode["multiplicity"]
                ));
            }
        }
        for member in case["members"].as_array().into_iter().flatten() {
            let id = member["member"].as_str().unwrap_or("");
            let name = project
                .model
                .analytical_members
                .iter()
                .find(|m| m.id.to_string() == id)
                .map_or_else(|| id.to_owned(), |m| m.name.clone());
            ui.label(format!(
                "Barra {name} ({}): {}, N = {:.4e} N",
                member["behavior"].as_str().unwrap_or(""),
                if member["active"] == true {
                    "ativa"
                } else {
                    "frouxa, sem rigidez"
                },
                number(&member["axial_force_n"]).unwrap_or(f64::NAN)
            ));
        }
        for support in case["supports"].as_array().into_iter().flatten() {
            ui.label(format!(
                "Apoio unilateral {} {}: {}",
                node_name(project, support["node"].as_str().unwrap_or("")),
                support["dof"].as_str().unwrap_or(""),
                if support["engaged"] == true {
                    "em contato"
                } else {
                    "descolado"
                }
            ));
        }
        for imperfection in case["imperfections"].as_array().into_iter().flatten() {
            ui.small(format!(
                "Imperfeição {} ({}): {}",
                imperfection["kind"].as_str().unwrap_or(""),
                imperfection["source"].as_str().unwrap_or(""),
                imperfection["justification"].as_str().unwrap_or("")
            ));
        }
    }
}

/// Monta o pedido de ações transferidas a partir dos controles do painel.
/// O JSON adicional usa o mesmo contrato do serviço (validado lá); as listas
/// são somadas às dos controles.
pub fn loads_request(
    project: &Project,
    self_weight: bool,
    live_load_kpa: &str,
    trace: &str,
    tributary: &str,
    extra_json: &str,
) -> Result<Value, String> {
    let mut loads = serde_json::Map::new();
    if !extra_json.trim().is_empty() {
        match serde_json::from_str::<Value>(extra_json) {
            Ok(Value::Object(map)) => loads = map,
            _ => return Err("Ações adicionais: informe um objeto JSON do contrato loads.".into()),
        }
    }
    let mut push = |key: &str, values: Vec<Value>| -> Result<(), String> {
        if values.is_empty() {
            return Ok(());
        }
        match loads
            .entry(key.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()))
        {
            Value::Array(list) => {
                list.extend(values);
                Ok(())
            }
            _ => Err(format!("Ações adicionais: '{key}' deve ser uma lista.")),
        }
    };
    let mut names = Vec::new();
    for name in tributary
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        let object = project
            .objects
            .iter()
            .find(|o| {
                o.name == name && prumo_domain::surfaces::metadata(o).ok().flatten().is_some()
            })
            .ok_or_else(|| format!("Laje tributária '{name}' não encontrada."))?;
        names.push(Value::String(object.id.to_string()));
    }
    push("tributary_surfaces", names)?;
    let text = live_load_kpa.trim().replace(',', ".");
    if !text.is_empty() {
        let kpa = text
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1.0e4)
            .ok_or("Sobrecarga inválida: informe kPa positivo.")?;
        let mut area = Vec::new();
        for object in &project.objects {
            let Ok(Some(record)) = prumo_domain::surfaces::metadata(object) else {
                continue;
            };
            // Só lajes horizontais: pressão vertical numa parede ficaria no
            // plano da casca (o serviço recusa).
            if record.surface.role != prumo_domain::model::PhysicalRole::AnalyticalSource
                || record.region.is_none()
                || record.surface.frame.normal()[2].abs() < 1.0 - 1.0e-9
            {
                continue;
            }
            area.push(serde_json::json!({
                "id": format!("sobrecarga_{}", area.len() + 1),
                "case_id": "sobrecarga",
                "origin": "sobrecarga uniforme",
                "surface_id": object.id,
                "pressure_pa": kpa * 1.0e3,
                "direction": [0.0, 0.0, -1.0],
            }));
        }
        if area.is_empty() {
            return Err("Não há laje analítica horizontal para receber a sobrecarga.".into());
        }
        push("area_loads", area)?;
    }
    let traced: Vec<Value> = trace
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| Value::String(t.to_owned()))
        .collect();
    push("trace", traced)?;
    if self_weight {
        if loads.contains_key("self_weight") {
            return Err("Peso próprio informado no controle e no JSON adicional.".into());
        }
        loads.insert("self_weight".into(), serde_json::json!({}));
    }
    Ok(Value::Object(loads))
}

fn component_name(ledger: &Value, id: &str) -> String {
    ledger["components"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["id"] == id)
        .and_then(|c| c["name"].as_str())
        .map_or_else(|| id.to_owned(), str::to_owned)
}

/// Livro de balanço: fechamento por caso, origem e pavimento; parcelas dos
/// apoios; caminho das ações rastreadas.
fn show_ledger(ui: &mut egui::Ui, project: &Project, ledger: &Value, current: bool) {
    if !ledger.is_object() {
        return;
    }
    ui.collapsing("Livro de balanço de cargas", |ui| {
        let status = ledger["status"].as_str().unwrap_or("");
        ui.colored_label(
            if status == "closed" { Color32::LIGHT_GREEN } else { Color32::LIGHT_RED },
            match status {
                "closed" => "Balanço fechado em todos os casos com carga, pavimentos e componentes dentro da tolerância.",
                "not_closed" => "Balanço NÃO fechado: veja os casos marcados.",
                "no_load" => "Nenhum caso com carga: nada a fechar.",
                _ => "Sem resultado resolvido: nada foi fechado nem aprovado.",
            },
        );
        if !current {
            ui.colored_label(Color32::YELLOW, "Livro obsoleto: o modelo mudou depois do cálculo.");
        }
        ui.small(format!(
            "Tolerância relativa {:.0e}; momentos em relação a ({:.3}; {:.3}; {:.3}) m. Não libera dimensionamento.",
            number(&ledger["tolerance"]).unwrap_or(f64::NAN),
            number(&ledger["reference_m"][0]).unwrap_or(f64::NAN),
            number(&ledger["reference_m"][1]).unwrap_or(f64::NAN),
            number(&ledger["reference_m"][2]).unwrap_or(f64::NAN),
        ));
        for case in ledger["cases"].as_array().into_iter().flatten() {
            let id = case["case"].as_str().unwrap_or("");
            ui.label(format!(
                "Caso {id}: aplicado Fz {:.4e} N, reações Fz {:.4e} N, erro {:.2e} ({})",
                number(&case["applied_force_n"][2]).unwrap_or(f64::NAN),
                number(&case["reactions_force_n"][2]).unwrap_or(f64::NAN),
                number(&case["relative_error"]).unwrap_or(f64::NAN),
                match case["status"].as_str() {
                    Some("closed") => "fechado",
                    Some("no_load") => "sem carga",
                    _ => "não fechado",
                }
            ));
            ui.collapsing(format!("Detalhes do caso {id}"), |ui| {
                for origin in case["by_origin"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "Origem {}: Fz {:.4e} N",
                        origin["origin"].as_str().unwrap_or(""),
                        number(&origin["force_n"][2]).unwrap_or(f64::NAN)
                    ));
                }
                for storey in case["storeys"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "Pavimento {}: próprio Fz {:.4e} N, acumulado {:.4e} N, reações {:.4e} N, transmitido abaixo {:.4e} N, erro {:.2e}",
                        storey["name"].as_str().unwrap_or(""),
                        number(&storey["own_applied_force_n"][2]).unwrap_or(f64::NAN),
                        number(&storey["applied_force_n"][2]).unwrap_or(f64::NAN),
                        number(&storey["reactions_force_n"][2]).unwrap_or(f64::NAN),
                        number(&storey["transmitted_below_force_n"][2]).unwrap_or(f64::NAN),
                        number(&storey["relative_error"]).unwrap_or(f64::NAN),
                    ));
                }
                for support in case["supports"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "Apoio {}: Fz {:.4e} N, parcela {:.2}%",
                        node_name(project, support["node"].as_str().unwrap_or("")),
                        number(&support["reaction_force_n"][2]).unwrap_or(f64::NAN),
                        100.0 * number(&support["share"]).unwrap_or(f64::NAN)
                    ));
                }
            });
        }
        for trace in ledger["traces"].as_array().into_iter().flatten() {
            let path: Vec<String> = trace["path"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|id| component_name(ledger, id))
                .collect();
            let supports: Vec<String> = trace["supports"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|id| node_name(project, id))
                .collect();
            ui.label(format!(
                "Caminho de {}: {} -> apoios {} ({})",
                trace["load_id"].as_str().unwrap_or(""),
                path.join(" -> "),
                supports.join(", "),
                if trace["closed"] == true { "fechado" } else { "não fechado" }
            ));
        }
        ui.collapsing("Regras de distribuição", |ui| {
            for rule in ledger["rules"].as_array().into_iter().flatten() {
                ui.small(rule.as_str().unwrap_or(""));
            }
        });
    });
}

/// Resolve os nomes digitados para identidades de nós analíticos.
/// Massas nodais do painel: "nó: kg; nó: kg", com origem obrigatória.
fn nodal_masses(
    project: &Project,
    text: &str,
    source: &str,
    justification: &str,
) -> Result<Vec<NodalMassRequest>, String> {
    let mut out = Vec::new();
    for item in text.split(';').map(str::trim).filter(|t| !t.is_empty()) {
        let (name, kg) = item
            .split_once(':')
            .ok_or_else(|| format!("Massa nodal '{item}': use nó: kg."))?;
        let name = name.trim();
        let node = project
            .model
            .analytical_nodes
            .iter()
            .find(|node| node.name == name)
            .ok_or_else(|| format!("Nó '{name}' não encontrado para a massa nodal."))?;
        let kg = kg
            .trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .ok_or_else(|| format!("Massa nodal '{item}': informe kg positivo."))?;
        if source.is_empty() || justification.is_empty() {
            return Err("Massas nodais exigem origem e justificativa.".into());
        }
        out.push(NodalMassRequest {
            node_id: node.id,
            kg,
            source: source.to_owned(),
            justification: justification.to_owned(),
        });
    }
    Ok(out)
}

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

/// Malha de cascas: qualidade, nós compartilhados, desenho e pontos singulares.
fn show_shells(ui: &mut egui::Ui, report: &Value, result: &Value) {
    let surfaces = report["surfaces"].as_array().cloned().unwrap_or_default();
    if surfaces.is_empty() {
        return;
    }
    ui.label(RichText::new("Malha de cascas").strong());
    ui.label("Picos em pontos singulares (cantos reentrantes, apoios, ligações e cargas pontuais) não são valores de dimensionamento.");
    for surface in &surfaces {
        ui.label(format!(
            "{}: {} cascas, {} nós, tamanho representativo {:.3} m, ângulos {:.1}° a {:.1}°, razão de aspecto máx. {:.2}, erro de área {:.1e}, {} nós compartilhados com o pórtico",
            surface["name"].as_str().unwrap_or(""),
            surface["elements"],
            surface["nodes"],
            number(&surface["representative_size_m"]).unwrap_or(f64::NAN),
            number(&surface["min_angle_deg"]).unwrap_or(f64::NAN),
            number(&surface["max_angle_deg"]).unwrap_or(f64::NAN),
            number(&surface["max_aspect_ratio"]).unwrap_or(f64::NAN),
            number(&surface["area_error"]).unwrap_or(f64::NAN),
            surface["shared_nodes"].as_array().map_or(0, Vec::len),
        ));
        for link in surface["section_links"].as_array().into_iter().flatten() {
            ui.label(format!(
                "Ligação pela seção ({}): {} nós da malha seguem o nó da barra por vínculos rígidos.",
                link["shape"].as_str().unwrap_or(""),
                link["linked_nodes"],
            ));
            for note in link["notes"].as_array().into_iter().flatten() {
                ui.label(format!("Aviso da ligação: {}", note.as_str().unwrap_or("")));
            }
        }
        draw_mesh(ui, surface);
    }
    let mesh = &result["shell_mesh"];
    if mesh.is_object() {
        ui.label(format!(
            "Formulação {}; giro no plano por penalidade α = {:.1e} (hipótese declarada); razão de empenamento máx. {:.2e}; t/√A máx. {:.3}",
            mesh["formulation"].as_str().unwrap_or(""),
            number(&mesh["drilling_factor"]).unwrap_or(f64::NAN),
            number(&mesh["max_warp_ratio"]).unwrap_or(f64::NAN),
            number(&mesh["max_thickness_to_span"]).unwrap_or(f64::NAN),
        ));
    }
    for case in result["cases"].as_array().into_iter().flatten() {
        for region in case["shell_regions"].as_array().into_iter().flatten() {
            let points = region["singular_points"].as_array().map_or(0, Vec::len);
            ui.label(format!(
                "Região {}: {} pontos singulares; momento máximo fora das zonas singulares {}; deslocamento máximo {:.3e} m{}. Picos liberados para dimensionamento: {}.",
                region["region"].as_str().unwrap_or(""),
                points,
                number(&region["peak_moment_regular_nm_per_m"])
                    .map_or_else(|| "indefinido".into(), |v| format!("{v:.3e} N·m/m")),
                number(&region["max_translation_m"]).unwrap_or(f64::NAN),
                if region["locking_suspected"] == true { "; suspeita de travamento por cisalhamento" } else { "" },
                if region["peaks_usable_for_design"] == true { "sim" } else { "não" }
            ));
            for point in region["singular_points"].as_array().into_iter().flatten() {
                ui.small(format!(
                    "Ponto singular {} ({}), raio {:.3} m",
                    point["kind"].as_str().unwrap_or(""),
                    point["node"].as_str().unwrap_or(""),
                    number(&point["radius_m"]).unwrap_or(f64::NAN)
                ));
            }
        }
    }
}

/// Desenha os quadriláteros da malha no plano local da superfície.
fn draw_mesh(ui: &mut egui::Ui, surface: &Value) {
    let quads: Vec<[[f64; 2]; 4]> = surface["outline_quads_local_m"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|quad| serde_json::from_value(quad.clone()).ok())
        .collect();
    if quads.is_empty() {
        return;
    }
    let (mut min, mut max) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in quads.iter().flatten() {
        for k in 0..2 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    let span = (max[0] - min[0]).max(max[1] - min[1]).max(1e-9);
    let side = 220.0_f32;
    let (response, painter) = ui.allocate_painter(egui::vec2(side, side), egui::Sense::hover());
    let rect = response.rect;
    let to_screen = |p: [f64; 2]| {
        egui::pos2(
            rect.left() + ((p[0] - min[0]) / span) as f32 * side,
            rect.bottom() - ((p[1] - min[1]) / span) as f32 * side,
        )
    };
    let stroke = egui::Stroke::new(0.5, Color32::GRAY);
    for quad in &quads {
        let points: Vec<egui::Pos2> = quad.iter().map(|p| to_screen(*p)).collect();
        painter.add(egui::Shape::closed_line(points, stroke));
    }
}

/// Estudo de convergência: estado global e classificação de cada grandeza.
fn show_study(ui: &mut egui::Ui, study: &Value, current: bool) {
    ui.label(RichText::new("Estudo de malha").strong());
    let status = study["status"].as_str().unwrap_or("");
    ui.colored_label(
        if status == "converged" { Color32::LIGHT_GREEN } else { Color32::LIGHT_RED },
        match status {
            "converged" => "Estudo de malha: grandezas regulares convergidas. Picos singulares continuam sem valor de dimensionamento.",
            "not_converged" => "Estudo de malha: há grandeza regular não convergida. Refine a malha ou revise o modelo.",
            "refused_by_translation" => "Estudo de malha recusado antes do cálculo. Veja os motivos.",
            _ => "Estudo de malha sem resultado aceito.",
        },
    );
    if !current {
        ui.colored_label(
            Color32::YELLOW,
            "Estudo obsoleto: o modelo mudou depois do estudo.",
        );
    }
    ui.small(study["criteria"].as_str().unwrap_or(""));
    for issue in study["translation_issues"].as_array().into_iter().flatten() {
        ui.label(
            RichText::new(format!(
                "{}: {}",
                issue["code"].as_str().unwrap_or(""),
                issue["message"].as_str().unwrap_or("")
            ))
            .color(Color32::LIGHT_RED),
        );
    }
    for level in study["levels"].as_array().into_iter().flatten() {
        ui.label(format!(
            "Nível {}: {} cascas, tamanho {:.3} m, estado {}",
            level["refinement_level"],
            level["shell_elements"],
            number(&level["representative_size_m"]).unwrap_or(f64::NAN),
            level["status"].as_str().unwrap_or("")
        ));
    }
    ui.collapsing("Grandezas do estudo de malha", |ui| {
        for quantity in study["quantities"].as_array().into_iter().flatten() {
            let a = &quantity["assessment"];
            let status = match a["status"].as_str().unwrap_or("") {
                "converged" => "convergida",
                "not_converged" => "não convergida",
                "singular" => "singular",
                other => other,
            };
            ui.label(format!(
                "{} {} [{}]: {}; ordem {}, GCI {}{}",
                quantity["quantity"].as_str().unwrap_or(""),
                quantity["region_id"].as_str().unwrap_or(""),
                quantity["unit"].as_str().unwrap_or(""),
                status,
                number(&a["observed_order"])
                    .map_or_else(|| "indefinida".into(), |v| format!("{v:.2}")),
                number(&a["gci_fine"])
                    .map_or_else(|| "indefinido".into(), |v| format!("{:.2} %", 100.0 * v)),
                if quantity["singular_region"] == true {
                    " (zona singular)"
                } else {
                    ""
                }
            ));
        }
    });
}

fn node_name(project: &Project, id: &str) -> String {
    project
        .model
        .analytical_nodes
        .iter()
        .find(|node| node.id.to_string() == id)
        .map_or_else(|| id.to_owned(), |node| node.name.clone())
}
