//! Operator catalogue. The selection and the confirmation are bound to
//! application IDs, never to a list position that can move on refresh.
use crate::ApplicationAction;
use crossterm::event::KeyCode;
use stratum_node_core::{ApplicationId, ApplicationState, ApplicationView};

#[derive(Debug, Clone, Default)]
pub(super) struct Menu {
    rows: Vec<ApplicationView>,
    index: usize,
    review: Option<(ApplicationId, ApplicationAction)>,
    pub(super) submit: Option<(ApplicationId, ApplicationAction)>,
    pub(super) notice: Option<String>,
}
impl Menu {
    pub(super) fn update(&mut self, rows: Vec<ApplicationView>) {
        let old = self.rows.get(self.index);
        self.index = old
            .and_then(|prev| rows.iter().position(|r| r.application == prev.application))
            .unwrap_or_default();
        if old != rows.get(self.index) {
            self.review = None;
        }
        self.rows = rows;
        self.notice = None;
    }
    pub(super) fn handle(&mut self, code: KeyCode) -> bool {
        if let Some(change) = self.review.take() {
            if code == KeyCode::Char('y') {
                self.submit = Some(change);
            }
            return true;
        }
        match code {
            KeyCode::Char('j') => {
                self.index = (self.index + 1).min(self.rows.len().saturating_sub(1));
            }
            KeyCode::Char('k') => self.index = self.index.saturating_sub(1),
            KeyCode::Enter => {
                if let Some(r) = self.rows.get(self.index) {
                    self.review = match r.state {
                        ApplicationState::Approved => {
                            Some((r.application, ApplicationAction::Withdraw))
                        }
                        ApplicationState::Withdrawn => {
                            Some((r.application, ApplicationAction::Approve))
                        }
                        _ => None,
                    };
                }
            }
            _ => return false,
        }
        true
    }
    pub(super) fn lines(&self) -> Vec<String> {
        let Some(row) = self.rows.get(self.index) else {
            return vec!["No applications loaded. Press r to refresh.".into()];
        };
        let mut lines = Vec::new();
        if let Some((id, action)) = self.review {
            let label = match action {
                ApplicationAction::Approve => "Approve again for new installations?",
                _ => "Withdraw? Installed copies keep running.",
            };
            lines.push(format!("{label}  y confirm · other key cancels"));
            lines.push(format!("Application {id}"));
        }
        if let Some(note) = &self.notice {
            lines.push(note.clone());
        }
        if self.review.is_none() {
            lines.push("j/k select · ↑/↓ scroll · Enter review · r refresh".into());
        }
        let m = &row.manifest;
        lines.extend([
            format!(
                "{} / {}   {}   {}   {}",
                self.index + 1,
                self.rows.len(),
                super::safe_text(&m.name, 48),
                super::safe_text(&m.version, 24),
                row.state
            ),
            format!(
                "{}   {:?}   {} installations",
                row.application, m.profile, row.installations
            ),
            format!("Image {}", row.image_id),
            format!(
                "Workspace {}   {} secret declarations   Egress {:?}",
                m.workspace,
                m.secrets.len(),
                row.egress_approval
            ),
        ]);
        if !m.tools.is_empty() {
            lines.push(format!(
                "Tools {}",
                super::safe_text(&m.tools.join(", "), 420)
            ));
        }
        for grant in &m.containers {
            lines.push(format!(
                "  {}  {:?}",
                super::safe_text(grant.path.as_ref(), 160),
                grant.operations
            ));
        }
        lines.push(String::new());
        for (i, r) in self
            .rows
            .iter()
            .enumerate()
            .skip(self.index.saturating_sub(2))
            .take(7)
        {
            lines.push(format!(
                "{} {:10}  {:?}  {} {}",
                if i == self.index { "›" } else { " " },
                r.state.to_string(),
                r.manifest.profile,
                super::safe_text(&r.manifest.name, 44),
                super::safe_text(&r.manifest.version, 20)
            ));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stratum_node_core::{JobCeilings, UnixTime, ValidManifest};
    fn row(byte: u8) -> ApplicationView {
        let manifest=ValidManifest::from_value(&serde_json::json!({
            "name":"echo","version":"1","image_id":format!("sha256:{}","10".repeat(32)),
            "profile":"sidecar","tools":["echo"],"containers":[{"path":"notes/","modes":["Read"],"operations":["GET"]}],
            "workspace":"none","max_body_bytes":65536
        }),&JobCeilings::DEFAULT).expect("manifest").into_manifest();
        ApplicationView {
            application: ApplicationId::from_bytes([byte; 16]),
            state: ApplicationState::Approved,
            image_id: manifest.image_id.clone(),
            manifest,
            approved_at: UnixTime::from_secs(1),
            installations: 0,
            egress_approval: stratum_node_core::EgressApproval::default(),
        }
    }
    #[test]
    fn confirmation_tracks_the_reviewed_row_and_is_cancelled_if_it_changes() {
        let mut menu = Menu::default();
        menu.update(vec![row(1), row(2)]);
        menu.handle(KeyCode::Enter);
        menu.update(vec![row(2), row(1)]);
        menu.handle(KeyCode::Char('y'));
        assert_eq!(
            menu.submit.take(),
            Some((row(1).application, ApplicationAction::Withdraw))
        );
        menu.handle(KeyCode::Enter);
        let mut changed = row(1);
        changed.state = ApplicationState::Withdrawn;
        menu.update(vec![changed]);
        menu.handle(KeyCode::Char('y'));
        assert_eq!(menu.submit, None);
        menu.handle(KeyCode::Enter);
        menu.handle(KeyCode::Char('y'));
        assert_eq!(
            menu.submit,
            Some((row(1).application, ApplicationAction::Approve))
        );
    }
}
