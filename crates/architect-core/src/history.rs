//! Snapshot undo/redo stack with floor-aware edit-target navigation.
//!
//! Captures edit-time `before_floor_id` and `after_floor_id` so Undo/Redo navigates
//! back to the affected floor automatically (falling back cleanly to a surviving floor).

use crate::model::Project;

pub const DEFAULT_MAX_HISTORY: usize = 100;

#[derive(Debug, Clone)]
struct HistoryEntry {
    project: Project,
    before_floor_id: String,
    after_floor_id: String,
}

#[derive(Debug, Clone)]
pub struct HistoryStack {
    undo_stack: Vec<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    max_entries: usize,
}

impl Default for HistoryStack {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_HISTORY)
    }
}

impl HistoryStack {
    pub fn new(max_entries: usize) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_entries: max_entries.max(1),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    pub fn truncate_undo(&mut self, len: usize) {
        self.undo_stack.truncate(len);
    }

    /// Record a committed edit: stores the pre-edit snapshot along with the floor active
    /// before and after the edit. Clears any redo branch.
    pub fn push(
        &mut self,
        before_project: Project,
        before_floor_id: impl Into<String>,
        after_floor_id: impl Into<String>,
    ) {
        self.redo_stack.clear();
        self.undo_stack.push(HistoryEntry {
            project: before_project,
            before_floor_id: before_floor_id.into(),
            after_floor_id: after_floor_id.into(),
        });
        if self.undo_stack.len() > self.max_entries {
            self.undo_stack.remove(0);
        }
    }

    /// Undo the latest edit. Returns `(restored_project, resolved_floor_id)`.
    pub fn undo(
        &mut self,
        current_project: Project,
        _current_floor_id: &str,
    ) -> Option<(Project, String)> {
        let entry = self.undo_stack.pop()?;
        let target_floor = resolve_floor_id(&entry.project, &entry.before_floor_id);
        self.redo_stack.push(HistoryEntry {
            project: current_project,
            before_floor_id: entry.before_floor_id,
            after_floor_id: entry.after_floor_id,
        });
        Some((entry.project, target_floor))
    }

    /// Redo the latest undone edit. Returns `(restored_project, resolved_floor_id)`.
    pub fn redo(
        &mut self,
        current_project: Project,
        _current_floor_id: &str,
    ) -> Option<(Project, String)> {
        let entry = self.redo_stack.pop()?;
        let target_floor = resolve_floor_id(&entry.project, &entry.after_floor_id);
        self.undo_stack.push(HistoryEntry {
            project: current_project,
            before_floor_id: entry.before_floor_id,
            after_floor_id: entry.after_floor_id,
        });
        Some((entry.project, target_floor))
    }
}

fn resolve_floor_id(project: &Project, preferred: &str) -> String {
    if project.floor(preferred).is_some() {
        return preferred.to_string();
    }
    project
        .floors
        .first()
        .map(|f| f.id.clone())
        .unwrap_or_default()
}
