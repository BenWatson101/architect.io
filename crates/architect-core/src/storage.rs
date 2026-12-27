//! Local file-first atomic persistence store (INV4 + INV5).
//!
//! Each project is stored as a self-contained, versioned, machine-path-free JSON file
//! inside the user's local application data folder (`projects/<id>.arch.json`).
//! Writes go through same-directory temporary files followed by atomic replacement.

use crate::model::{demo_projects, new_id, AppSettings, Project};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const PROJECT_FORMAT_ID: &str = "architect.io/project";
pub const PROJECT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectEnvelope {
    pub format: String,
    pub schema_version: u32,
    pub project: Project,
}

impl ProjectEnvelope {
    pub fn wrap(project: Project) -> Self {
        Self {
            format: PROJECT_FORMAT_ID.to_string(),
            schema_version: PROJECT_SCHEMA_VERSION,
            project,
        }
    }

    pub fn validate_and_unwrap(self) -> Result<Project, String> {
        if self.format != PROJECT_FORMAT_ID {
            return Err(format!(
                "Unsupported project file format '{}' (expected '{}')",
                self.format, PROJECT_FORMAT_ID
            ));
        }
        if self.schema_version != PROJECT_SCHEMA_VERSION {
            return Err(format!(
                "Unsupported schema version {} (this build supports version {})",
                self.schema_version, PROJECT_SCHEMA_VERSION
            ));
        }
        self.project.validate()?;
        Ok(self.project)
    }
}

#[derive(Debug, Clone)]
pub struct LocalStore {
    root_dir: PathBuf,
}

impl LocalStore {
    pub fn default_location() -> Self {
        let root = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("ArchitectIO");
        Self { root_dir: root }
    }

    pub fn with_root(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn projects_dir(&self) -> PathBuf {
        self.root_dir.join("projects")
    }

    fn settings_path(&self) -> PathBuf {
        self.root_dir.join("settings.json")
    }

    fn seeded_marker_path(&self) -> PathBuf {
        self.root_dir.join(".seeded")
    }

    fn project_path(&self, project_id: &str) -> PathBuf {
        let safe: String = project_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        self.projects_dir().join(format!("{safe}.arch.json"))
    }

    fn ensure_dirs(&self) -> Result<(), String> {
        fs::create_dir_all(self.projects_dir())
            .map_err(|e| format!("Failed to create storage directory: {e}"))
    }

    /// Load all projects and settings from disk. Seeds demo projects on first launch only
    /// (controlled by a `.seeded` marker so deleting all projects leaves an empty register).
    pub fn load_or_seed(&self) -> (Vec<Project>, AppSettings, Vec<String>) {
        let mut warnings = Vec::new();
        if let Err(e) = self.ensure_dirs() {
            warnings.push(e);
            return (demo_projects(), AppSettings::default(), warnings);
        }

        let settings = self.load_settings(&mut warnings);
        let mut projects = self.load_all_projects(&mut warnings);

        if !self.seeded_marker_path().exists() && projects.is_empty() {
            let demos = demo_projects();
            for p in &demos {
                if let Err(e) = self.save_project(p) {
                    warnings.push(e);
                }
            }
            let _ = write_atomic(&self.seeded_marker_path(), b"1");
            projects = demos;
        }

        projects.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
        (projects, settings, warnings)
    }

    fn load_settings(&self, warnings: &mut Vec<String>) -> AppSettings {
        let path = self.settings_path();
        if !path.exists() {
            return AppSettings::default();
        }
        match fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<AppSettings>(&raw) {
                Ok(mut s) => {
                    s.sanitize();
                    s
                }
                Err(e) => {
                    warnings.push(format!("Settings file could not be parsed (using defaults): {e}"));
                    AppSettings::default()
                }
            },
            Err(e) => {
                warnings.push(format!("Could not read settings: {e}"));
                AppSettings::default()
            }
        }
    }

    fn load_all_projects(&self, warnings: &mut Vec<String>) -> Vec<Project> {
        let dir = self.projects_dir();
        let Ok(entries) = fs::read_dir(&dir) else {
            return Vec::new();
        };

        let mut projects = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            match read_project_file(&path) {
                Ok(proj) => projects.push(proj),
                Err(e) => {
                    warnings.push(format!(
                        "Skipped unreadable project {}: {e}",
                        path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
                    ));
                }
            }
        }
        projects
    }

    pub fn save_project(&self, project: &Project) -> Result<(), String> {
        project.validate()?;
        self.ensure_dirs()?;
        let envelope = ProjectEnvelope::wrap(project.clone());
        let bytes = serde_json::to_vec_pretty(&envelope)
            .map_err(|e| format!("Failed to serialize project: {e}"))?;
        let path = self.project_path(&project.id);
        write_atomic(&path, &bytes)
    }

    pub fn delete_project(&self, project_id: &str) -> Result<(), String> {
        let path = self.project_path(project_id);
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("Failed to delete project file: {e}"))?;
        }
        Ok(())
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), String> {
        self.ensure_dirs()?;
        let bytes = serde_json::to_vec_pretty(settings)
            .map_err(|e| format!("Failed to serialize settings: {e}"))?;
        write_atomic(&self.settings_path(), &bytes)
    }

    /// Restore the seeded demo projects without deleting unrelated user projects if desired,
    /// or replace existing demo IDs with fresh demo copies.
    pub fn reset_demos(&self) -> Result<Vec<Project>, String> {
        self.ensure_dirs()?;
        let demos = demo_projects();
        for p in &demos {
            self.save_project(p)?;
        }
        let _ = write_atomic(&self.seeded_marker_path(), b"1");
        let mut warnings = Vec::new();
        let mut all = self.load_all_projects(&mut warnings);
        all.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
        Ok(all)
    }

    /// Import an external portable `.arch.json` file into the local library.
    pub fn import_project_from_file(
        &self,
        path: &Path,
        existing_ids: &[String],
    ) -> Result<Project, String> {
        let mut proj = read_project_file(path)?;
        if existing_ids.iter().any(|id| id == &proj.id) {
            proj.id = new_id("proj");
        }
        self.save_project(&proj)?;
        Ok(proj)
    }

    /// Save a portable copy of a project to an arbitrary file path.
    pub fn save_project_copy_to_file(path: &Path, project: &Project) -> Result<(), String> {
        project.validate()?;
        let envelope = ProjectEnvelope::wrap(project.clone());
        let bytes = serde_json::to_vec_pretty(&envelope)
            .map_err(|e| format!("Failed to serialize project: {e}"))?;
        write_atomic(path, &bytes)
    }
}

pub fn read_project_file(path: &Path) -> Result<Project, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("Read error: {e}"))?;
    let env: ProjectEnvelope =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON: {e}"))?;
    env.validate_and_unwrap()
}

/// Same-directory write-to-temp, flush/sync, then replace target safely on Windows & Unix.
fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "Target path has no parent directory".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("Failed to create parent dir: {e}"))?;

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("data");
    let pid = std::process::id();
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}"));

    {
        let mut f = fs::File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temporary file: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("Failed to write temporary file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("Failed to sync temporary file to disk: {e}"))?;
    }

    // On Windows fs::rename fails if destination exists; replace safely.
    if target.exists() {
        let backup = parent.join(format!(".{file_name}.bak.{pid}"));
        let _ = fs::remove_file(&backup);
        fs::rename(target, &backup).map_err(|e| format!("Failed to stage target backup: {e}"))?;
        match fs::rename(&tmp_path, target) {
            Ok(()) => {
                let _ = fs::remove_file(&backup);
                Ok(())
            }
            Err(e) => {
                let _ = fs::rename(&backup, target);
                let _ = fs::remove_file(&tmp_path);
                Err(format!("Failed to replace target file: {e}"))
            }
        }
    } else {
        fs::rename(&tmp_path, target).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("Failed to commit file: {e}")
        })
    }
}
