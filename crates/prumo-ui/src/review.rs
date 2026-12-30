//! PRU-020: guided review before calculation. The panel reads the same
//! `review::report` served to MCP and emits the shared `edit_review` command.
use crate::UiAction;
use crate::layout::text_field;
use prumo_domain::review::{self, ReviewEdit, Severity, StepStatus};
use prumo_domain::{Command, Project, model::ModelEdit};
use uuid::Uuid;

#[derive(Default)]
pub struct ReviewPanel {
    pub justification: String,
    pub message: String,
}

impl ReviewPanel {
    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Revisão guiada do modelo", |ui| {
            let report = match review::report(project) {
                Ok(report) => report,
                Err(error) => {
                    ui.label(error.to_string());
                    return;
                }
            };
            ui.label(&report.notice);
            ui.horizontal_wrapped(|ui| {
                for step in &report.steps {
                    let status = match step.status {
                        StepStatus::Complete => "concluída",
                        StepStatus::AwaitingConfirmation => "aguarda confirmação",
                        StepStatus::Blocked => "bloqueada",
                    };
                    ui.label(format!("Etapa {}: {status}", step.label));
                }
            });
            ui.strong(format!("Etapa atual: {}", report.current_step.label()));
            ui.label(if report.ready_for_calculation {
                "Modelo pronto para o cálculo. O cálculo ainda não está disponível; nada foi aprovado."
            } else {
                "Há pendências que impedem o cálculo. Corrija os impedimentos e confirme as situações intencionais."
            });
            ui.label("Emissão validada: impedida.");
            text_field(ui, "Justificativa da confirmação", &mut self.justification);
            for finding in &report.findings {
                ui.separator();
                let severity = match finding.severity {
                    Severity::Blocker => "Impedimento",
                    Severity::Confirm if finding.acknowledgement.is_some() => "Confirmado",
                    Severity::Confirm => "Confirmar",
                    Severity::Information => "Informação",
                };
                ui.strong(format!("{severity} ({}): {}", finding.step.label(), finding.title));
                ui.label(format!("Causa: {}", finding.cause));
                if !finding.locations.is_empty() {
                    let mut places: Vec<_> = finding.locations.iter().map(|l| format!("{} {}", l.kind, l.name)).collect();
                    if finding.more_locations > 0 {
                        places.push(format!("e mais {}", finding.more_locations));
                    }
                    ui.label(format!("Onde: {}", places.join(", ")));
                }
                ui.label(format!("Impacto: {}", finding.impact));
                for alternative in &finding.alternatives {
                    ui.label(format!("Alternativa: {alternative}"));
                }
                if let Some(ack) = &finding.acknowledgement {
                    ui.horizontal(|ui| {
                        ui.label(format!("Justificativa de {}: {}", ack.actor, ack.justification));
                        if ui.button(format!("Retirar confirmação: {}", finding.title)).clicked() {
                            push(project, ReviewEdit::Withdraw { id: ack.id }, actions);
                        }
                    });
                } else if finding.severity == Severity::Confirm
                    && ui.button(format!("Confirmar: {}", finding.title)).clicked()
                {
                    if self.justification.trim().chars().count() < 10 {
                        self.message = "Escreva uma justificativa de pelo menos 10 caracteres antes de confirmar.".into();
                    } else {
                        push(
                            project,
                            ReviewEdit::Acknowledge {
                                id: Uuid::new_v4(),
                                fingerprint: finding.fingerprint.clone(),
                                justification: self.justification.clone(),
                            },
                            actions,
                        );
                        self.justification.clear();
                        self.message.clear();
                    }
                }
            }
            if !report.obsolete_acknowledgements.is_empty() {
                ui.separator();
                ui.label(format!(
                    "{} confirmação(ões) antiga(s) não correspondem mais ao modelo e não liberam nada.",
                    report.obsolete_acknowledgements.len()
                ));
            }
            if !self.message.is_empty() {
                ui.label(&self.message);
            }
        });
    }
}

fn push(project: &Project, command: ReviewEdit, actions: &mut Vec<UiAction>) {
    actions.push(UiAction::command(Command::EditModel {
        expected_revision: project.revision,
        edit: ModelEdit::EditReview { command },
    }));
}
