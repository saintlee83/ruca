//! Saves a project's settings page. The other pages save each change at once; this one waits
//! for Save, or for being left, as its fields are checked together.
use crate::{
    Desktop, Page, Project,
    sidebar::{FormatterFields, ProjectPage},
    state::Settings,
};
use ruca_workspace::formatter::Formatter;
use std::{io, path::Path};

#[cfg(test)]
mod tests;

/// The name, the base, the formatter's fields and the presets.
pub(crate) type Fields = (String, String, [String; 3], Vec<(String, String)>);

impl ProjectPage {
    pub(crate) fn fields(&self) -> Fields {
        let f = &self.formatter;
        (
            self.name.clone(),
            self.base.clone(),
            [&f.program, &f.arguments, &f.include].map(String::clone),
            self.presets.clone(),
        )
    }

    fn changed(&self, settings: &Settings) -> bool {
        self.saved.as_ref().is_some_and(|s| *s != self.fields())
            || self.setup.dirty
            || self.icon.changed(settings, &self.project)
    }
}

impl Desktop {
    pub(crate) fn open_project_page(&mut self, project: Project) {
        let shown = self.settings_project.as_ref();
        if shown.is_some_and(|page| page.project.path == project.path) {
            return;
        }
        self.leave_project_page();
        let kept = &mut self.unsaved_projects;
        let page = match kept.iter().position(|p| p.project.path == project.path) {
            Some(at) => kept.remove(at),
            None => self.project_page(project),
        };
        self.settings_project = Some(page);
    }

    /// Saves what was changed on the page and closes it. What is refused comes back with it.
    pub(crate) fn leave_project_page(&mut self) {
        let Some(mut page) = self.settings_project.take() else {
            return;
        };
        let there = self.projects.iter().any(|p| p.path == page.project.path);
        if !there || !page.changed(&self.settings) {
            return;
        }
        if let Err(e) = self.save_project_page(&mut page, false) {
            self.error = Some(format!(
                "The settings of {} were not saved. Open them again to correct this: {e}",
                page.project.name
            ));
            self.unsaved_projects.push(page);
        }
    }

    /// However the settings page was left.
    pub(super) fn close_left_project(&mut self) {
        if self.page != Page::Settings {
            self.leave_project_page();
        }
    }

    pub(super) fn save_project_page(
        &mut self,
        page: &mut ProjectPage,
        asked: bool,
    ) -> io::Result<()> {
        page.icon.validate()?;
        page.setup.validate()?;
        // Only Save itself, or another command typed, trusts a program that changed on disk.
        let edited = |saved: &Fields| saved.2 != page.fields().2;
        let formatter =
            (asked || page.saved.as_ref().is_none_or(edited)).then_some(&page.formatter);
        let chosen = formatter.is_some();
        let formatter = formatter.map(FormatterFields::chosen).transpose()?;
        if !asked && let Some(Some(now)) = &formatter {
            // The same words can mean another program by now.
            let stored = self.store.formatter(&page.project.path)?;
            let same = |f: &Formatter| (&f.program, &f.sha256) == (&now.program, &now.sha256);
            let typed = page.formatter.program.trim();
            let kept = page.saved.as_ref().is_some_and(|s| s.2[0].trim() == typed)
                || stored
                    .as_ref()
                    .is_some_and(|f| f.program == Path::new(typed));
            if kept && !stored.as_ref().is_some_and(same) {
                return Err(io::Error::other(
                    "The formatter's program is not the one that was chosen. Press Save to choose it as it is now.",
                ));
            }
        }
        self.save_project(
            &page.project,
            &page.name,
            page.base.trim(),
            formatter,
            &page.presets,
        )?;
        page.formatter.changed &= !chosen;
        page.setup.apply(&mut self.settings, &page.project);
        page.icon.apply(&mut self.settings, &page.project);
        page.project.name = page.name.trim().to_owned();
        page.saved = Some(page.fields());
        Ok(())
    }
}
