#![forbid(unsafe_code)]
use prumo_app::{
    ProjectService,
    access::{AccessScope, ProjectGrant},
};
use prumo_domain::Project;
use prumo_domain::components::QualificationReport;
use prumo_domain::storage::{StorageAction, StorageState};
use prumo_ui::{ProjectView, UiAction};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::{self, JoinHandle};

struct QualificationJob {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<QualificationReport, prumo_app::AppError>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for QualificationJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum AnalysisOutcome {
    Linear(Box<prumo_app::LinearAnalysisReport>),
    MeshStudy(Box<prumo_app::MeshStudyReport>),
    Nonlinear(Box<prumo_app::NonlinearAnalysisReport>),
    Design(Box<prumo_app::design::DesignReport>),
}

struct AnalysisJob {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<AnalysisOutcome, prumo_app::AppError>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for AnalysisJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub struct Desktop {
    pub view: ProjectView,
    pub project: Option<Project>,
    project_basis_sha256: Option<String>,
    service: Option<ProjectService>,
    qualification: Option<QualificationJob>,
    analysis: Option<AnalysisJob>,
}

impl Desktop {
    pub fn new(path: PathBuf) -> Self {
        let view = ProjectView {
            path: path.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let mut app = Self {
            view,
            project: None,
            project_basis_sha256: None,
            service: None,
            qualification: None,
            analysis: None,
        };
        app.select(path, false);
        app
    }

    fn select(&mut self, path: PathBuf, report_missing: bool) {
        self.view.viewport = Default::default();
        self.view.layout = Default::default();
        self.view.framing = Default::default();
        self.view.surfaces = Default::default();
        self.view.assemblies = Default::default();
        self.view.references = Default::default();
        self.view.ifc = Default::default();
        self.view.transactions = Default::default();
        self.view.geometry = Default::default();
        self.view.catalogue = Default::default();
        self.qualification = None;
        self.analysis = None;
        self.view.analysis = Default::default();
        self.view.components = Default::default();
        self.view.registry = Default::default();
        self.view.model = Default::default();
        self.view.storage = Default::default();
        self.project_basis_sha256 = None;
        let selected_path = path.to_string_lossy().into_owned();
        self.view.path = selected_path.clone();
        self.view.selected_path.clear();
        match ProjectService::open_scoped(
            path,
            ProjectGrant {
                project_id: None,
                scopes: vec![
                    AccessScope::Read,
                    AccessScope::Model,
                    AccessScope::Calculation,
                ],
                disciplines: None,
            },
            "interface-local",
        ) {
            Ok(service) => {
                match service.read_with_basis() {
                    Ok((project, hash)) => {
                        self.view.project_name = project.name.clone();
                        self.view.report(
                            format!("Projeto aberto. Revisão {}.", project.revision),
                            false,
                        );
                        self.project = Some(project);
                        self.project_basis_sha256 = Some(hash);
                    }
                    Err(error) => {
                        self.project = None;
                        if report_missing || !matches!(error, prumo_app::AppError::NotFound) {
                            self.view.report(error.to_string(), true);
                        }
                    }
                }
                self.service = Some(service);
                self.view.components.inventory = self
                    .service
                    .as_ref()
                    .map(ProjectService::component_inventory)
                    .unwrap_or_default();
                self.view.selected_path = selected_path;
                self.refresh_storage();
                if self.project.is_some() {
                    self.refresh_registry();
                    self.refresh_transactions();
                }
            }
            Err(error) => {
                self.service = None;
                self.project = None;
                self.view.report(error.to_string(), true);
            }
        }
    }

    pub fn render(&mut self, ui: &mut eframe::egui::Ui) {
        self.poll_qualification();
        self.poll_analysis();
        if self.qualification.is_some() || self.analysis.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
        let actions = self.view.show(ui, self.project.as_ref());
        let changed = !actions.is_empty();
        for action in actions {
            self.dispatch(action);
        }
        if changed {
            ui.ctx().request_repaint();
        }
    }

    /// PRU-018: reads the IFC file chosen on this computer, bounded by the
    /// import limit, and hands only its text to the panel. Nothing is written.
    fn load_ifc_file(&mut self, path: &str) {
        let Some(project) = &self.project else {
            self.view
                .report("Abra o projeto antes de ler um arquivo IFC.", true);
            return;
        };
        match read_ifc_file(std::path::Path::new(path.trim())) {
            Ok((name, content)) => {
                self.view.ifc.load(project, name, content);
                if self.view.ifc.diff.is_some() {
                    self.view.report(
                        "Arquivo IFC lido. Confira perdas e diferenças antes de importar.",
                        false,
                    );
                } else {
                    let message = self.view.ifc.message.clone();
                    self.view.report(message, true);
                }
            }
            Err(error) => self.view.report(error, true),
        }
    }

    pub fn dispatch(&mut self, action: UiAction) {
        match action {
            UiAction::ExportWebProject => {
                match self
                    .editor_service()
                    .and_then(|service| service.export_web_view())
                {
                    Ok(export) => self.view.report(
                        format!(
                            "Projeto exportado ao lado do arquivo atual: {}",
                            export.file_name
                        ),
                        false,
                    ),
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::View(command) => {
                match self
                    .editor_service()
                    .and_then(|service| service.view_command(command))
                {
                    Ok(report) => {
                        self.view.viewport.state = report.state;
                        self.view.report(
                            "Vista atualizada. O modelo permanece na mesma revisão.",
                            false,
                        );
                    }
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::RefreshTransactions => self.refresh_transactions(),
            UiAction::PreviewTransaction(request) => {
                match self
                    .editor_service()
                    .and_then(|s| s.preview_transaction(*request))
                {
                    Ok(preview) => {
                        self.view.transactions.preview = Some(preview);
                        self.view.report(
                            "Prévia do lote pronta. Confira as alterações antes de aplicar.",
                            false,
                        );
                    }
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::ApplyTransaction(hash) => {
                let result = self
                    .editor_service()
                    .and_then(|s| s.apply_transaction(&hash));
                self.finish_transaction(result);
            }
            UiAction::UndoTransaction(request) => {
                let result = self
                    .editor_service()
                    .and_then(|s| s.undo_transaction(*request));
                self.finish_transaction(result);
            }
            UiAction::RedoTransaction(request) => {
                let result = self
                    .editor_service()
                    .and_then(|s| s.redo_transaction(*request));
                self.finish_transaction(result);
            }
            UiAction::InspectGeometry(filter) => {
                self.view.geometry.report = None;
                match self
                    .editor_service()
                    .and_then(|s| s.geometry_report(&filter))
                {
                    Ok(report) => {
                        self.view.geometry.report = Some(report);
                        self.view.report("Inspeção geométrica concluída.", false);
                    }
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::PreviewGeometry(repairs) => {
                self.view.geometry.preview = None;
                match self
                    .editor_service()
                    .and_then(|s| s.geometry_repair_preview(&repairs))
                {
                    Ok(preview) => {
                        self.view.geometry.preview = Some(preview);
                        self.view.report(
                            "Confira dimensões e conexões antes de aplicar a correção.",
                            false,
                        );
                    }
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::InspectFace(face) => {
                self.view.geometry.face_report = None;
                match self
                    .editor_service()
                    .and_then(|s| s.inspect_geometry_face(&face))
                {
                    Ok(report) => {
                        self.view.geometry.face_report = Some(report);
                        self.view.report("Conferência da face concluída.", false);
                    }
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::RunVerification => {
                self.view.geometry.verification = None;
                match self
                    .editor_service()
                    .and_then(|s| s.run_verification_suite())
                {
                    Ok(report) => {
                        let passed = report.passed();
                        match serde_json::to_value(report) {
                            Ok(value) => {
                                self.view.geometry.verification = Some(value);
                                self.view.report(if passed {"Casos de referência aprovados. Não houve cálculo do projeto."}else{"A bateria encontrou falhas. Confira os casos."},!passed);
                            }
                            Err(error) => self.view.report(error.to_string(), true),
                        }
                    }
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::RunQualification => self.start_qualification(),
            UiAction::AnalyseCatalogueSection(id) => {
                self.view.catalogue.section_report = None;
                match self.editor_service().and_then(|s| s.catalogue_section(id)) {
                    Ok(report) => {
                        match serde_json::to_value(report) {
                            Ok(value) => {
                                self.view.catalogue.section_report = Some(value);
                                self.view.report("Propriedades calculadas. Confira método e convergência da torção.",false);
                            }
                            Err(error) => self.view.report(error.to_string(), true),
                        }
                    }
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::InspectCatalogueMaterial(id, conditions) => {
                self.view.catalogue.material_report = None;
                match self
                    .editor_service()
                    .and_then(|s| s.catalogue_material(id, &conditions))
                {
                    Ok(report) => match serde_json::to_value(report) {
                        Ok(value) => {
                            self.view.catalogue.material_report = Some(value);
                            self.view.report(
                                "Estado do material consultado nas condições informadas.",
                                false,
                            );
                        }
                        Err(error) => self.view.report(error.to_string(), true),
                    },
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::RunAnalysis(request) => self.start_analysis(*request),
            UiAction::RunNonlinearAnalysis(request) => self.start_nonlinear_analysis(request),
            UiAction::ExploreResults(query) => self.explore_results(query),
            UiAction::RunDesign(request) => self.start_design(request),
            UiAction::PreviewWind(id) => self.preview_wind(id),
            UiAction::CancelAnalysis => {
                if let Some(job) = &self.analysis {
                    job.cancel.store(true, Ordering::Release);
                }
            }
            UiAction::CancelQualification => {
                if let Some(job) = &self.qualification {
                    job.cancel.store(true, Ordering::Release);
                }
            }
            UiAction::RefreshRegistry => self.refresh_registry(),
            UiAction::RefreshModel => self.refresh_model(),
            UiAction::RefreshStorage => self.refresh_storage(),
            UiAction::Storage(action) => self.execute_storage(*action),
            UiAction::AssessCapability(id) => {
                if let Some(service) = &self.service {
                    match service.final_result_gate(&id) {
                        Ok(report) => self.view.registry.gate = Some(report),
                        Err(error) => self.view.report(error.to_string(), true),
                    }
                }
            }
            UiAction::LoadIfcFile(path) => self.load_ifc_file(&path),
            UiAction::Open(path) => self.select(PathBuf::from(path), true),
            UiAction::ImportReference(request) => {
                let Some(project) = &self.project else {
                    self.view
                        .report("Abra o projeto antes de importar referências.", true);
                    return;
                };
                let revision = project.revision;
                match prumo_app::reference_import_from_host_file(
                    std::path::Path::new(&request.path),
                    &request.name,
                    request.unit,
                    request.paper_scale_denominator,
                ) {
                    Ok(reference) => {
                        self.dispatch(UiAction::command(prumo_app::Command::EditModel {
                            expected_revision: revision,
                            edit: prumo_domain::model::ModelEdit::EditReferences {
                                command: prumo_domain::references::ReferenceEdit::Import {
                                    id: request.id,
                                    reference: Box::new(reference),
                                },
                            },
                        }))
                    }
                    Err(error) => self.view.report(error.to_string(), true),
                }
            }
            UiAction::Refresh => {
                if let Some(service) = &self.service {
                    match service.read_with_basis() {
                        Ok((project, hash)) => {
                            if self
                                .project
                                .as_ref()
                                .is_some_and(|previous| previous != &project)
                            {
                                self.clear_qualification();
                            }
                            if self.project.as_ref().is_some_and(|previous| {
                                previous.id != project.id
                                    || (previous.revision == project.revision
                                        && previous != &project)
                            }) {
                                self.view.registry = Default::default();
                                self.view.model = Default::default();
                            }
                            self.view.project_name = project.name.clone();
                            self.project = Some(project);
                            self.project_basis_sha256 = Some(hash);
                            self.view.model.trace.snapshot = None;
                            self.view.geometry.clear_evidence();
                            self.view.catalogue.clear_evidence();
                            self.view.report("Projeto reaberto do disco.", false);
                            self.refresh_registry();
                            self.refresh_storage();
                            self.refresh_transactions();
                            self.refresh_analysis_state();
                        }
                        Err(prumo_app::AppError::PermissionDenied) => {
                            // Reopening is an explicit host action. A replaced
                            // file needs a new session, never a relaxed grant on
                            // the session that was bound to the previous UUID.
                            let storage_expanded = self.view.storage.expanded;
                            self.select(PathBuf::from(&self.view.selected_path), true);
                            // Preserve navigation only. The new session and
                            // storage view discard every old confirmation.
                            self.view.storage.expanded |= storage_expanded;
                        }
                        Err(error) => {
                            self.clear_editor();
                            self.refresh_storage();
                            self.view.report(error.to_string(), true);
                        }
                    }
                }
            }
            UiAction::Command(command) => {
                let creating = matches!(&*command, prumo_app::Command::Create { .. });
                if !creating && self.project.is_none() {
                    self.view
                        .report("Abra o projeto antes de alterar o modelo.", true);
                    return;
                }
                if self.project.is_some() && self.view.path != self.view.selected_path {
                    self.view.report(
                        "Abra o arquivo selecionado antes de alterar o projeto.",
                        true,
                    );
                    return;
                }
                if creating && self.project.is_none() {
                    self.select(PathBuf::from(&self.view.path), false);
                }
                if self.view.transactions.should_stage(&command)
                    && let Some(project) = &self.project
                {
                    match self.view.transactions.stage(project, *command) {
                        Ok(()) => self.view.report(
                            "Alteração adicionada ao lote. Confira a prévia antes de aplicar.",
                            false,
                        ),
                        Err(error) => self.view.report(error, true),
                    }
                    return;
                }
                if let Some(service) = &self.service {
                    let service = if creating {
                        service.clone()
                    } else {
                        let Some((project, hash)) = self
                            .project
                            .as_ref()
                            .zip(self.project_basis_sha256.as_ref())
                        else {
                            self.view.report(
                                "Reabra o arquivo para conferir a base antes de editar.",
                                true,
                            );
                            return;
                        };
                        match service.with_write_basis(project.id, hash.clone()) {
                            Ok(service) => service,
                            Err(error) => {
                                self.view.report(error.to_string(), true);
                                return;
                            }
                        }
                    };
                    match service.execute(*command) {
                        Ok(project) => {
                            let revision = project.revision;
                            self.clear_qualification();
                            if !self.accept_saved_project(project) {
                                return;
                            }
                            self.view
                                .report(format!("Alteração salva. Revisão {revision}."), false);
                            self.view.model.trace.snapshot = None;
                            self.view.model.error = None;
                            self.refresh_registry();
                            self.refresh_storage();
                        }
                        Err(error) => {
                            self.refresh_storage();
                            self.view.report(error.to_string(), true);
                        }
                    }
                }
            }
        }
    }

    fn clear_editor(&mut self) {
        self.view.viewport = Default::default();
        self.view.layout = Default::default();
        self.view.framing = Default::default();
        self.view.surfaces = Default::default();
        self.view.assemblies = Default::default();
        self.view.transactions = Default::default();
        self.view.geometry = Default::default();
        self.view.catalogue = Default::default();
        self.clear_qualification();
        self.project = None;
        self.project_basis_sha256 = None;
        self.view.registry = Default::default();
        self.view.model = Default::default();
    }

    fn accept_saved_project(&mut self, expected: Project) -> bool {
        let message = match self.service.as_ref().map(ProjectService::read_with_basis) {
            Some(Ok((project, hash))) if project == expected => {
                self.view.project_name = project.name.clone();
                self.project = Some(project);
                self.project_basis_sha256 = Some(hash);
                self.view.geometry.clear_evidence();
                self.view.catalogue.clear_evidence();
                self.refresh_transactions();
                self.refresh_analysis_state();
                return true;
            }
            Some(Ok(_)) => "O arquivo mudou depois da operação. Reabra para conferir o projeto atual antes de editar.".into(),
            Some(Err(error)) => format!("A operação terminou, mas o arquivo não pôde ser conferido: {error}. Reabra antes de editar."),
            None => "Reabra o arquivo para conferir o resultado da operação antes de editar.".into(),
        };
        self.clear_editor();
        self.refresh_storage();
        self.view.report(message, true);
        false
    }

    fn editor_service(&self) -> Result<ProjectService, prumo_app::AppError> {
        if self.view.path != self.view.selected_path {
            return Err(prumo_app::AppError::InvalidInput(
                "Abra o arquivo selecionado antes de continuar.".into(),
            ));
        }
        let (project, hash) = self
            .project
            .as_ref()
            .zip(self.project_basis_sha256.as_ref())
            .ok_or_else(|| {
                prumo_app::AppError::InvalidInput("Abra um projeto antes de continuar.".into())
            })?;
        self.service
            .as_ref()
            .ok_or(prumo_app::AppError::NotFound)?
            .with_write_basis(project.id, hash.clone())
    }

    fn refresh_transactions(&mut self) {
        if self.project.is_none() {
            self.view.transactions.history = None;
            return;
        }
        match self.editor_service().and_then(|s| s.transaction_history()) {
            Ok(history) => self.view.transactions.history = Some(history),
            Err(error) => {
                self.view.transactions.history = None;
                self.view.report(error.to_string(), true);
            }
        }
    }

    fn finish_transaction(
        &mut self,
        result: Result<prumo_domain::transactions::TransactionResult, prumo_app::AppError>,
    ) {
        match result {
            Ok(result) => {
                self.clear_qualification();
                if !self.accept_saved_project(result.project) {
                    return;
                }
                self.view.transactions.clear_pending();
                self.refresh_registry();
                self.refresh_storage();
                self.refresh_transactions();
                self.view.report(
                    if result.replayed {
                        "Operação já registrada. O projeto atual foi preservado."
                    } else {
                        "Operação salva com histórico e revisão atualizados."
                    },
                    false,
                );
            }
            Err(error) => {
                self.refresh_storage();
                self.view.report(error.to_string(), true);
            }
        }
    }

    fn refresh_registry(&mut self) {
        if let Some(service) = &self.service {
            match (
                service.normative_package_preview(),
                service.coverage_audit(),
            ) {
                (Ok(preview), Ok(audit)) => {
                    if self.project.as_ref().map(|project| project.revision)
                        != preview.project_revision
                    {
                        self.view.report("O projeto mudou em outra instância. Reabra para conferir a revisão atual.",true);
                        return;
                    }
                    self.view.registry.gate = None;
                    self.view.registry.catalog = Some(preview.candidate.catalog.clone());
                    self.view.registry.audit = Some(audit);
                    self.view.registry.candidate = Some(preview.candidate);
                }
                (Err(error), _) | (_, Err(error)) => self.view.report(error.to_string(), true),
            }
        }
    }

    fn refresh_storage(&mut self) {
        let Some(service) = &self.service else {
            return;
        };
        let inspection = match service.storage_status() {
            Err(prumo_app::AppError::PermissionDenied) => {
                // The trusted desktop may inspect the selected path again,
                // using a separate read-only session. Keep the editing session
                // bound to its original project until the user reopens it.
                self.clear_editor();
                self.view.report(
                    "O arquivo contém outro projeto. Reabra para conferir seu conteúdo antes de editar.",
                    true,
                );
                ProjectService::open(
                    PathBuf::from(&self.view.selected_path),
                    prumo_app::AccessMode::ReadOnly,
                    "interface-diagnostico",
                )
                .and_then(|diagnostic| diagnostic.storage_status())
            }
            result => result,
        };
        match inspection {
            Ok(status) => {
                let loaded_identity = self
                    .project
                    .as_ref()
                    .map(|project| (project.id, project.revision));
                let observed_identity = status.project_id.zip(status.revision);
                // The model and its basis came from the same read. A later
                // diagnosis cannot authorize new bytes for that earlier model.
                let changed_file = loaded_identity.is_some()
                    && (loaded_identity != observed_identity
                        || self.project_basis_sha256.as_ref() != status.primary_sha256.as_ref());
                if matches!(
                    status.state,
                    StorageState::Invalid | StorageState::Unsupported | StorageState::Missing
                ) || (status.state == StorageState::RecoveryAvailable
                    && status.project_id.is_none())
                    || changed_file
                {
                    self.clear_editor();
                }
                if changed_file {
                    self.view.report("O arquivo mudou desde a abertura. Reabra para conferir o projeto atual antes de editar.", true);
                }
                self.view.storage.accept(status);
            }
            Err(error) => {
                self.view.storage.clear_confirmations();
                self.view.storage.status = None;
                self.view.storage.expanded = true;
                self.view.report(error.to_string(), true);
            }
        }
    }

    fn execute_storage(&mut self, action: StorageAction) {
        if self.view.path != self.view.selected_path || self.view.selected_path.is_empty() {
            self.view.storage.clear_confirmations();
            self.view.report(
                "Abra o arquivo selecionado antes de alterar seu armazenamento.",
                true,
            );
            return;
        }
        let Some(service) = &self.service else {
            return;
        };
        match service.execute_storage(action) {
            Ok(result) => {
                if self.project.as_ref() != Some(&result.project) {
                    self.clear_qualification();
                    self.view.model = Default::default();
                }
                if !self.accept_saved_project(result.project) {
                    return;
                }
                self.view.report(result.message, false);
                self.refresh_registry();
                self.refresh_storage();
            }
            Err(error) => {
                self.refresh_storage();
                self.view.report(error.to_string(), true);
            }
        }
    }

    fn refresh_model(&mut self) {
        if let Some(service) = &self.service {
            match service.model_snapshot() {
                Ok(snapshot) => {
                    if self
                        .project
                        .as_ref()
                        .map(|project| (project.id, project.revision))
                        != Some((snapshot.project_id, snapshot.source_revision))
                    {
                        self.view.model.trace.snapshot = None;
                        self.view.report("O projeto mudou em outra instância. Reabra para consultar o snapshot atual.", true);
                        return;
                    }
                    self.view.model.trace.snapshot = Some(snapshot);
                    self.view.report(
                        "Snapshot e dependências conferidos na revisão exibida.",
                        false,
                    );
                }
                Err(error) => self.view.report(error.to_string(), true),
            }
        }
    }

    fn start_qualification(&mut self) {
        if self.qualification.is_some() {
            return;
        }
        if self.view.path != self.view.selected_path {
            self.view.report(
                "Abra o arquivo selecionado antes de iniciar a consulta.",
                true,
            );
            return;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        let thread = thread::spawn(move || {
            let result = service.qualify_components_with_cancel(&worker_cancel);
            let _ = sender.send(result);
        });
        self.view.components.report = None;
        self.view.components.running = true;
        self.qualification = Some(QualificationJob {
            cancel,
            receiver,
            thread: Some(thread),
        });
    }

    fn start_analysis(&mut self, request: prumo_ui::analysis::AnalysisRequest) {
        if self.analysis.is_some() {
            return;
        }
        if self.view.path != self.view.selected_path {
            self.view.report(
                "Abra o arquivo selecionado antes de iniciar a análise.",
                true,
            );
            return;
        }
        let service = match self.editor_service() {
            Ok(service) => service,
            Err(error) => {
                self.view.report(error.to_string(), true);
                return;
            }
        };
        let options = prumo_app::LinearAnalysisOptions {
            formulation: if request.timoshenko {
                prumo_solver::Formulation::Timoshenko
            } else {
                prumo_solver::Formulation::EulerBernoulli
            },
            formulation_justification: request.justification,
            substructures: if request.condensed_nodes.is_empty() {
                Vec::new()
            } else {
                vec![prumo_app::SubstructureRequest {
                    name: "Subsistema condensado".into(),
                    node_ids: request.condensed_nodes,
                }]
            },
            surfaces: prumo_app::SurfaceMeshOptions {
                target_size_m: request.mesh_size_m,
                refinement_level: request.refinement_level,
                support_connection: if request.section_connection {
                    prumo_app::SupportConnection::Section
                } else {
                    prumo_app::SupportConnection::Node
                },
                ..Default::default()
            },
            second_order: request.second_order.as_ref().map(second_order_settings),
            modal: request.modal.as_ref().map(modal_options),
            dynamic: match request.dynamic.map(serde_json::from_value).transpose() {
                Ok(dynamic) => dynamic,
                Err(error) => {
                    self.view
                        .report(format!("Resposta dinâmica inválida: {error}"), true);
                    return;
                }
            },
            loads: match serde_json::from_value(request.loads) {
                Ok(loads) => loads,
                Err(error) => {
                    self.view.report(format!("Ações inválidas: {error}"), true);
                    return;
                }
            },
            ..Default::default()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        let revision = request.expected_revision;
        let study = request.mesh_study;
        // O mesmo serviço usado pelo MCP (prumo.analysis.run / mesh_study).
        let thread = thread::spawn(move || {
            let result = if study {
                service
                    .run_mesh_study(revision, options, &worker_cancel)
                    .map(|r| AnalysisOutcome::MeshStudy(Box::new(r)))
            } else {
                service
                    .run_linear_analysis(revision, options, &worker_cancel)
                    .map(|r| AnalysisOutcome::Linear(Box::new(r)))
            };
            let _ = sender.send(result);
        });
        self.view.analysis.running = true;
        self.analysis = Some(AnalysisJob {
            cancel,
            receiver,
            thread: Some(thread),
        });
    }

    /// PRU-027: o mesmo serviço de `prumo.analysis.nonlinear_run`.
    fn start_nonlinear_analysis(&mut self, request: prumo_ui::nonlinear::NonlinearRequest) {
        if self.analysis.is_some() {
            return;
        }
        if self.view.path != self.view.selected_path {
            self.view.report(
                "Abra o arquivo selecionado antes de iniciar a análise.",
                true,
            );
            return;
        }
        let options: prumo_app::NonlinearAnalysisOptions =
            match serde_json::from_value(request.options) {
                Ok(options) => options,
                Err(error) => {
                    self.view.nonlinear.message = format!("Opções inválidas: {error}");
                    return;
                }
            };
        let service = match self.editor_service() {
            Ok(service) => service,
            Err(error) => {
                self.view.report(error.to_string(), true);
                return;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        let revision = request.expected_revision;
        let thread = thread::spawn(move || {
            let result = service
                .run_nonlinear_analysis(revision, options, &worker_cancel)
                .map(|r| AnalysisOutcome::Nonlinear(Box::new(r)));
            let _ = sender.send(result);
        });
        self.view.nonlinear.running = true;
        self.analysis = Some(AnalysisJob {
            cancel,
            receiver,
            thread: Some(thread),
        });
    }

    /// PRU-033: as mesmas pressões de `prumo.design.wind`.
    fn preview_wind(&mut self, id: prumo_ui::design::Uuid) {
        let preview = self
            .editor_service()
            .and_then(|service| service.wind_preview(id))
            .and_then(|preview| Ok(serde_json::to_value(preview)?));
        match preview {
            Ok(value) => self.view.design.wind = Some(value),
            Err(error) => {
                self.view.design.wind = None;
                self.view.report(error.to_string(), true);
            }
        }
    }

    /// PRU-040: a mesma consulta de `prumo.results.explore`.
    fn explore_results(&mut self, query: serde_json::Value) {
        self.view.results.view = None;
        let view = serde_json::from_value::<prumo_app::design::ResultsQuery>(query)
            .map_err(prumo_app::AppError::from)
            .and_then(|q| self.editor_service()?.explore_results(&q))
            .and_then(|v| Ok(serde_json::to_value(v)?));
        match view {
            Ok(value) => self.view.results.view = Some(value),
            Err(error) => self.view.results.message = error.to_string(),
        }
    }

    /// PRU-030 a PRU-045: o mesmo serviço de `prumo.design.run`.
    fn start_design(&mut self, request: prumo_ui::design::DesignRunRequest) {
        if self.analysis.is_some() {
            return;
        }
        if self.view.path != self.view.selected_path {
            self.view.report(
                "Abra o arquivo selecionado antes de iniciar a análise.",
                true,
            );
            return;
        }
        let options: prumo_app::design::DesignRequest =
            match serde_json::from_value(request.request) {
                Ok(options) => options,
                Err(error) => {
                    self.view.design.message = format!("Pedido inválido: {error}");
                    return;
                }
            };
        let service = match self.editor_service() {
            Ok(service) => service,
            Err(error) => {
                self.view.report(error.to_string(), true);
                return;
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        let revision = request.expected_revision;
        let thread = thread::spawn(move || {
            let result = service
                .run_design(revision, options, &worker_cancel)
                .map(|r| AnalysisOutcome::Design(Box::new(r)));
            let _ = sender.send(result);
        });
        self.view.design.running = true;
        self.analysis = Some(AnalysisJob {
            cancel,
            receiver,
            thread: Some(thread),
        });
    }

    /// Recebe o resultado do processo de cálculo sem bloquear a interface.
    pub fn poll_analysis(&mut self) {
        let result = self
            .analysis
            .as_ref()
            .and_then(|job| match job.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(prumo_app::AppError::InvalidInput(
                        "A análise foi encerrada sem resposta.".into(),
                    )))
                }
            });
        let Some(result) = result else {
            return;
        };
        self.analysis = None;
        self.view.analysis.running = false;
        self.view.nonlinear.running = false;
        self.view.design.running = false;
        let own_panel = match &result {
            Ok(AnalysisOutcome::Nonlinear(r)) => {
                Some((false, r.status == "solved", serde_json::to_value(r)))
            }
            Ok(AnalysisOutcome::Design(r)) => {
                Some((true, r.status == "solved", serde_json::to_value(r)))
            }
            _ => None,
        };
        if let Some((design, accepted, value)) = own_panel {
            match value {
                Ok(value) if design => {
                    self.view.design.report = Some(value);
                    self.view.results.view = None;
                }
                Ok(value) => self.view.nonlinear.report = Some(value),
                Err(error) => {
                    self.view.report(error.to_string(), true);
                    return;
                }
            }
            if let Some(Ok((project, hash))) =
                self.service.as_ref().map(ProjectService::read_with_basis)
            {
                self.project = Some(project);
                self.project_basis_sha256 = Some(hash);
                self.refresh_transactions();
            }
            self.refresh_analysis_state();
            self.view.report(
                if design {
                    if accepted {
                        "Análise das bases concluída. Resultado em qualificação, sem dimensionamento."
                    } else {
                        "A análise das bases não produziu resultado aceito. Confira os motivos."
                    }
                } else if accepted {
                    "Análise não linear concluída. Resultado em qualificação, sem dimensionamento."
                } else {
                    "A análise não linear não produziu resultado aceito. Confira a trajetória e os diagnósticos."
                },
                !accepted,
            );
            return;
        }
        let (status, value, study) = match result {
            Ok(AnalysisOutcome::Linear(report)) => {
                (report.status.clone(), serde_json::to_value(&report), false)
            }
            Ok(AnalysisOutcome::MeshStudy(report)) => {
                (report.status.clone(), serde_json::to_value(&report), true)
            }
            Ok(AnalysisOutcome::Nonlinear(_) | AnalysisOutcome::Design(_)) => return,
            Err(error) => {
                self.view.report(error.to_string(), true);
                return;
            }
        };
        match value {
            Ok(value) if study => self.view.analysis.study = Some(value),
            Ok(value) => self.view.analysis.report = Some(value),
            Err(error) => {
                self.view.report(error.to_string(), true);
                return;
            }
        }
        // O registro do resumo cria uma revisão sem alterar o modelo.
        if let Some(Ok((project, hash))) =
            self.service.as_ref().map(ProjectService::read_with_basis)
        {
            self.project = Some(project);
            self.project_basis_sha256 = Some(hash);
            self.refresh_transactions();
        }
        self.refresh_analysis_state();
        let accepted = if study {
            status == "converged"
        } else {
            status == "solved"
        };
        self.view.report(
            match (study, accepted) {
                (false, true) => "Análise linear concluída. Resultado em qualificação, sem dimensionamento.",
                (false, false) => "A análise não produziu resultado aceito. Confira os diagnósticos.",
                (true, true) => "Estudo de malha concluído: grandezas regulares convergidas. Sem dimensionamento.",
                (true, false) => "Estudo de malha sem convergência das grandezas regulares. Confira a classificação.",
            },
            !accepted,
        );
    }

    fn refresh_analysis_state(&mut self) {
        if let Some(service) = &self.service {
            self.view.analysis.current = matches!(
                service.last_linear_analysis(),
                Ok(Some(last)) if last.current
            );
            self.view.analysis.study_current = matches!(
                service.last_mesh_study(),
                Ok(Some((_, current))) if current
            );
            self.view.nonlinear.current = matches!(
                service.last_nonlinear_analysis(),
                Ok(Some(last)) if last.current
            );
            let kind = self.view.design.report.as_ref().and_then(|report| {
                serde_json::from_value::<prumo_app::design::DesignKind>(report["kind"].clone()).ok()
            });
            self.view.design.current = kind.is_some_and(
                |kind| matches!(service.last_design(kind), Ok(Some(last)) if last.current),
            );
            // Um resultado novo ou obsoleto não deixa a vista antiga na tela.
            let stale = self.view.results.view.as_ref().is_some_and(|v| {
                let kind = serde_json::from_value(v["evidence"]["kind"].clone()).ok();
                kind.and_then(|k| service.last_design(k).ok().flatten())
                    .is_none_or(|last| {
                        v["evidence"]["current"] != last.current
                            || v["evidence"]["result_sha256"]
                                != serde_json::json!(last.report.result_sha256)
                    })
            });
            if stale {
                self.view.results.view = None;
            }
        }
    }

    fn clear_qualification(&mut self) {
        self.qualification = None;
        self.view.components.running = false;
        self.view.components.report = None;
    }

    pub fn poll_qualification(&mut self) {
        let result = self
            .qualification
            .as_ref()
            .and_then(|job| match job.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(prumo_app::AppError::InvalidInput(
                        "O processo de qualificação foi encerrado sem resposta.".into(),
                    )))
                }
            });
        if let Some(result) = result {
            self.qualification = None;
            self.view.components.running = false;
            match result {
                Ok(report) => {
                    if report
                        .basis
                        .as_ref()
                        .map(|basis| (basis.project_id, basis.revision))
                        != self
                            .project
                            .as_ref()
                            .map(|project| (project.id, project.revision))
                    {
                        self.view.components.report = None;
                        self.view.report("A revisão do projeto mudou durante os ensaios. Atualize o projeto e consulte novamente.",true);
                        return;
                    }
                    let passed = report.passed();
                    self.view.components.report = Some(report);
                    self.view.report(
                        if passed {
                            "Ensaios concluídos. Nenhum estado de engenharia foi alterado."
                        } else {
                            "A qualificação encontrou divergências. Confira os detalhes."
                        },
                        !passed,
                    );
                }
                Err(error) => self.view.report(error.to_string(), true),
            }
        }
    }
}

impl eframe::App for Desktop {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        eframe::egui::CentralPanel::default().show(ui, |ui| self.render(ui));
    }
}

/// Reads a regular file of at most `MAX_SOURCE_BYTES` through the shared host
/// reader (no links, pipes or devices; a file swapped or grown during the read
/// is refused). The text must be valid UTF-8; other bytes are refused instead
/// of being guessed.
pub fn read_ifc_file(path: &std::path::Path) -> Result<(String, String), String> {
    let bytes = prumo_app::read_regular_host_file(
        path,
        prumo_domain::ifc_import::MAX_SOURCE_BYTES as u64,
        "importação IFC",
    )
    .map_err(|error| format!("Arquivo IFC recusado: {error}"))?;
    let content = String::from_utf8(bytes)
        .map_err(|_| "Arquivo IFC recusado: conteúdo não é texto STEP válido.".to_string())?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Arquivo IFC".into());
    Ok((name, content))
}

/// Converte as escolhas do painel no contrato de segunda ordem do motor.
/// Escolhas modais do painel no mesmo pedido do serviço usado pelo MCP.
fn modal_options(request: &prumo_ui::analysis::ModalRequest) -> prumo_app::ModalOptions {
    let origin = |source: &str, justification: &str| prumo_solver::ValueOrigin {
        source: source.to_owned(),
        justification: justification.to_owned(),
    };
    prumo_app::ModalOptions {
        modes: request.modes,
        mass_matrix: if request.lumped {
            prumo_solver::MassMatrixKind::Lumped
        } else {
            prumo_solver::MassMatrixKind::Consistent
        },
        segments_per_member: request.segments_per_member,
        max_iterations: request.max_iterations,
        material_density: request.material_density,
        nodal_masses: request
            .nodal_masses
            .iter()
            .map(|n| prumo_app::ModalNodalMass {
                node_id: n.node_id,
                translational_kg: [n.kg; 3],
                rotational_kg_m2: [0.0; 3],
                origin: origin(&n.source, &n.justification),
            })
            .collect(),
        actions_as_mass: request
            .actions
            .as_ref()
            .map(|actions| prumo_app::ActionsAsMass {
                nature: if actions.nature == "variable" {
                    prumo_solver::LoadMassNature::Variable
                } else {
                    prumo_solver::LoadMassNature::Permanent
                },
                factor: actions.factor,
                origin: origin(&actions.source, &actions.justification),
                excludes_self_weight: actions.excludes_self_weight,
            }),
        participation: prumo_solver::ParticipationCriterion {
            directions: [
                prumo_solver::Direction::X,
                prumo_solver::Direction::Y,
                prumo_solver::Direction::Z,
            ]
            .into_iter()
            .zip(request.directions)
            .filter_map(|(d, on)| on.then_some(d))
            .collect(),
            minimum_ratio: request.minimum_ratio,
            origin: origin(&request.source, &request.justification),
        },
    }
}

fn second_order_settings(
    request: &prumo_ui::analysis::SecondOrderRequest,
) -> prumo_solver::NonlinearSettings {
    prumo_solver::NonlinearSettings {
        formulation: match request.formulation {
            "first_order" => prumo_solver::GeometricFormulation::FirstOrder,
            "corotational" => prumo_solver::GeometricFormulation::Corotational,
            _ => prumo_solver::GeometricFormulation::PDelta,
        },
        segments_per_member: request.segments_per_member,
        load_steps: request.load_steps,
        buckling: request
            .buckling
            .then(prumo_solver::BucklingSettings::default),
        imperfections: request
            .sway
            .iter()
            .map(|sway| prumo_solver::Imperfection::GlobalSway {
                direction: sway.direction,
                ratio: sway.ratio,
                origin: prumo_solver::ImperfectionOrigin {
                    source: sway.source.clone(),
                    justification: sway.justification.clone(),
                },
            })
            .collect(),
        ..Default::default()
    }
}
