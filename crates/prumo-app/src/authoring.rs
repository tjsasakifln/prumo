//! Read-only model inspection and session navigation used by both UI and MCP.
//! View changes never publish a technical revision or revive stale evidence.
use crate::{AppError, ProjectService, invalid_input};
use prumo_domain::view::{ViewCommand, ViewReport};
use serde::Serialize;
use std::io::Write;

#[derive(Clone, Debug, Serialize)]
pub struct WebViewExport {
    pub project_id: uuid::Uuid,
    pub revision: u64,
    pub file_name: String,
    pub content_sha256: String,
    pub snapshot_sha256: String,
}

fn report(
    project: &prumo_domain::Project,
    value: impl Serialize,
) -> Result<serde_json::Value, AppError> {
    let mut value = serde_json::to_value(value)?;
    let snapshot = prumo_domain::canonical::model_snapshot(project).map_err(invalid_input)?;
    value["project_id"] = serde_json::json!(project.id);
    value["revision"] = serde_json::json!(project.revision);
    value["snapshot_sha256"] = serde_json::json!(snapshot.sha256);
    Ok(value)
}

impl ProjectService {
    /// A host may bind a view to the exact file shown in its editor. Check that
    /// basis on the very same immutable read used below, so a concurrent change
    /// cannot be substituted between a preliminary check and the actual query.
    fn visible_project(&self) -> Result<prumo_domain::Project, AppError> {
        self.grant.check_scope(crate::AccessScope::Read)?;
        let file = self.load_primary()?;
        self.grant.check_full_read(&file.project)?;
        self.check_write_basis(&file)?;
        Ok(file.project)
    }

    /// The trusted host chooses the project directory. Neither UI nor MCP can
    /// choose an output path or replace an existing unrelated file.
    pub fn export_web_view(&self) -> Result<WebViewExport, AppError> {
        self.grant().check_scope(crate::AccessScope::Model)?;
        let project = self.visible_project()?;
        let bytes = serde_json::to_vec_pretty(&project)?;
        if bytes.len() > 32 * 1024 * 1024 {
            return Err(AppError::InvalidInput(
                "A cópia excede o limite de 32 MiB do visualizador web. O projeto foi preservado."
                    .into(),
            ));
        }
        let content_sha256 = prumo_domain::canonical::hash_bytes(&bytes);
        let snapshot = prumo_domain::canonical::model_snapshot(&project).map_err(invalid_input)?;
        let stem: String = self
            .path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .take(40)
            .collect();
        let file_name = format!(
            "{stem}-rev-{}-{}.view.json",
            project.revision,
            &content_sha256[..16]
        );
        let output = self.path.with_file_name(&file_name);
        crate::reject_non_regular(&output)?;
        if output.exists() {
            if std::fs::read(&output)? != bytes {
                return Err(AppError::InvalidInput(
                    "Já existe outro conteúdo com o nome da exportação. O arquivo foi preservado."
                        .into(),
                ));
            }
        } else {
            let parent = output.parent().ok_or(AppError::NotFound)?;
            let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
            temporary.write_all(&bytes)?;
            temporary.as_file().sync_all()?;
            temporary
                .persist_noclobber(&output)
                .map_err(|error| error.error)?;
        }
        Ok(WebViewExport {
            project_id: project.id,
            revision: project.revision,
            file_name,
            content_sha256,
            snapshot_sha256: snapshot.sha256,
        })
    }

    pub fn framing_inspection(&self, object_id: uuid::Uuid) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::framing::inspect(&project, object_id).map_err(invalid_input)?,
        )
    }

    pub fn surface_inspection(&self, object_id: uuid::Uuid) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::surfaces::inspect(&project, object_id).map_err(invalid_input)?,
        )
    }

    pub fn surface_preview(
        &self,
        spec: &prumo_domain::surfaces::SurfaceSpec,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::surfaces::preview(&project, spec).map_err(invalid_input)?,
        )
    }

    pub fn assembly_inspection(
        &self,
        object_id: uuid::Uuid,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::assemblies::inspect(&project, object_id).map_err(invalid_input)?,
        )
    }

    pub fn assembly_preview(
        &self,
        spec: &prumo_domain::assemblies::AssemblySpec,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::assemblies::preview(&project, spec).map_err(invalid_input)?,
        )
    }

    /// PRU-016: degrees of freedom, hypotheses and local mechanism diagnosis.
    pub fn mechanics_report(&self) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::mechanics::analyse(&project).map_err(invalid_input)?,
        )
    }

    /// PRU-020: guided review with blockers, confirmations and the missing
    /// calculation. The same report is served to the interface and to MCP.
    pub fn review_report(&self) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::review::report(&project).map_err(invalid_input)?,
        )
    }

    /// PRU-019: parametric groups, propagation plan and starter models.
    pub fn patterns_report(&self) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::patterns::report(&project).map_err(invalid_input)?,
        )
    }

    /// PRU-017: list of references, or one reference with entities, layers,
    /// scale, placement history and dimension checks.
    pub fn references_report(
        &self,
        reference_id: Option<uuid::Uuid>,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        match reference_id {
            Some(id) => report(
                &project,
                prumo_domain::references::inspect(&project, id).map_err(invalid_input)?,
            ),
            None => report(
                &project,
                serde_json::json!({
                    "references": prumo_domain::references::overview(&project).map_err(invalid_input)?,
                    "status": "reference",
                    "calculable": false,
                }),
            ),
        }
    }

    pub fn reference_calibration_preview(
        &self,
        reference_id: uuid::Uuid,
        calibration: &prumo_domain::references::CalibrationInput,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::references::calibration_preview(&project, reference_id, calibration)
                .map_err(invalid_input)?,
        )
    }

    pub fn reference_vectorization(
        &self,
        reference_id: uuid::Uuid,
        options: prumo_domain::references::VectorizeOptions,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::references::vectorize(&project, reference_id, options)
                .map_err(invalid_input)?,
        )
    }

    pub fn reference_conversion_preview(
        &self,
        reference_id: uuid::Uuid,
        conversion: &prumo_domain::references::ConversionInput,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::references::conversion_preview(&project, reference_id, conversion)
                .map_err(invalid_input)?,
        )
    }

    /// PRU-018: IFC reference sets, one source page or one element in full.
    pub fn ifc_inspect(
        &self,
        source_id: Option<uuid::Uuid>,
        guid: Option<&prumo_domain::identity::IfcGuid>,
        offset: usize,
        limit: usize,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::ifc_import::inspect(&project, source_id, guid, offset, limit)
                .map_err(invalid_input)?,
        )
    }

    /// PRU-018: read-only comparison of file text with a stored reference
    /// (or with nothing, for a first import). Same reader as the import edit.
    pub fn ifc_diff(
        &self,
        source_id: Option<uuid::Uuid>,
        content: &str,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::ifc_import::diff_text(&project, source_id, content)
                .map_err(invalid_input)?,
        )
    }

    /// PRU-018: dry run of a promotion; the project is not written.
    pub fn ifc_promotion_preview(
        &self,
        source_id: uuid::Uuid,
        items: Vec<prumo_domain::ifc_import::PromotionItem>,
        connection: Option<prumo_domain::ifc_import::ConnectionRule>,
    ) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        report(
            &project,
            prumo_domain::ifc_import::preview_promotion(&project, source_id, items, connection)
                .map_err(invalid_input)?,
        )
    }

    pub fn view_report(&self) -> Result<ViewReport, AppError> {
        let project = self.visible_project()?;
        let mut state = self.view_state.lock().map_err(|_| {
            AppError::InvalidInput(
                "A sessão de navegação não está disponível. Reabra o projeto.".into(),
            )
        })?;
        state.synchronize(&project);
        state.report(&project).map_err(invalid_input)
    }

    pub fn view_command(&self, command: ViewCommand) -> Result<ViewReport, AppError> {
        let project = self.visible_project()?;
        self.view_state
            .lock()
            .map_err(|_| {
                AppError::InvalidInput(
                    "A sessão de navegação não está disponível. Reabra o projeto.".into(),
                )
            })?
            .apply(&project, command)
            .map_err(invalid_input)
    }

    pub fn layout_view(&self) -> Result<serde_json::Value, AppError> {
        let project = self.read()?;
        let layout = prumo_domain::layout::state(&project).map_err(invalid_input)?;
        let snapshot = prumo_domain::canonical::model_snapshot(&project).map_err(invalid_input)?;
        Ok(
            serde_json::json!({"project_id":project.id,"revision":project.revision,
            "snapshot_sha256":snapshot.sha256,"layout":layout,"length_unit":"m"}),
        )
    }

    pub fn layout_measure(&self, expression: &str) -> Result<serde_json::Value, AppError> {
        self.read()?;
        let value = prumo_domain::layout::parse_length(expression).map_err(invalid_input)?;
        Ok(serde_json::json!({"expression":expression,"value_m":value,"length_unit":"m"}))
    }

    pub fn layout_snap(
        &self,
        request: &prumo_domain::layout::SnapRequest,
    ) -> Result<prumo_domain::layout::SnapProposal, AppError> {
        prumo_domain::layout::propose_snap(&self.read()?, request).map_err(invalid_input)
    }
}

/// Reads a regular host file chosen by the user, with a byte limit.
///
/// The path is checked without following links before it is opened, so a
/// named pipe or device is never opened (opening one could block). The open
/// descriptor is then checked again and, on Unix, must be the same file that
/// was inspected; a swap between the two steps is refused. At most
/// `limit + 1` bytes are read, so a file that grows is refused too.
pub fn read_regular_host_file(
    path: &std::path::Path,
    limit: u64,
    purpose: &str,
) -> Result<Vec<u8>, AppError> {
    use std::io::Read;
    let inspected = std::fs::symlink_metadata(path)?;
    if !inspected.file_type().is_file() {
        return Err(AppError::InvalidInput(format!(
            "Escolha um arquivo regular para {purpose}, sem link simbólico."
        )));
    }
    if inspected.len() > limit {
        return Err(AppError::InvalidInput(format!(
            "O arquivo tem {} bytes e excede o limite de {limit} bytes para {purpose}.",
            inspected.len()
        )));
    }
    let file = std::fs::File::open(path)?;
    let opened = file.metadata()?;
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        opened.dev() == inspected.dev() && opened.ino() == inspected.ino()
    };
    #[cfg(not(unix))]
    let same = true;
    if !opened.is_file() || !same {
        return Err(AppError::InvalidInput(
            "O arquivo mudou entre a verificação e a abertura; escolha-o de novo.".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(AppError::InvalidInput(
            "O arquivo cresceu durante a leitura e excede o limite.".into(),
        ));
    }
    Ok(bytes)
}

/// PRU-017: reads a reference file chosen by the trusted host (never by MCP).
/// Only a regular file up to the domain limit is accepted; the bytes travel in
/// the common `import` command, so interface and MCP share one validation.
pub fn reference_import_from_host_file(
    path: &std::path::Path,
    name: &str,
    unit: Option<prumo_domain::references::DrawingUnit>,
    paper_scale_denominator: Option<f64>,
) -> Result<prumo_domain::references::ImportInput, AppError> {
    let bytes = read_regular_host_file(
        path,
        prumo_domain::references::MAX_SOURCE_BYTES as u64,
        "referências",
    )?;
    let file_name: String = path
        .file_name()
        .map(|x| {
            x.to_string_lossy()
                .chars()
                .filter(|c| !c.is_control())
                .take(160)
                .collect()
        })
        .filter(|x: &String| !x.trim().is_empty())
        .unwrap_or_else(|| "referencia".into());
    Ok(prumo_domain::references::ImportInput {
        name: name.into(),
        file_name,
        content_base64: prumo_domain::references::encode_base64(&bytes),
        unit,
        paper_scale_denominator,
        page: None,
        placement: None,
    })
}
