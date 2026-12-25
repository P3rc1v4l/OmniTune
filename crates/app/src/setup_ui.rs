//! The one question of the installer: where OmniTune should go. Asked at the first installation.
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, Ui};
use omni_core::settings::UserSettings;
use omni_core::{Lang, product};
use omni_sys::setup;

use crate::ui::{theme, widgets};

/// Nobody there: carry on with the usual place and ask again next time.
const TIMEOUT: Duration = Duration::from_secs(600);

pub struct Question {
    lang: Lang,
    text: String,
    problem: String,
    default: PathBuf,
    /// Set once the user decided.
    pub chosen: Option<PathBuf>,
}

impl Question {
    pub fn new(lang: Lang, suggestion: &Path, default: PathBuf) -> Self {
        Self { lang, text: suggestion.display().to_string(), problem: String::new(), default, chosen: None }
    }

    fn word(&self, de: &'static str, en: &'static str) -> &'static str {
        if self.lang == Lang::De { de } else { en }
    }

    fn accept(&mut self) {
        let Some(path) = setup::resolve_root(&self.text) else {
            self.problem = self
                .word("Bitte einen vollen Pfad auf einem Laufwerk angeben.", "Please enter a full path on a drive.")
                .into();
            return;
        };
        let usual = path.as_os_str().eq_ignore_ascii_case(self.default.as_os_str());
        match (!usual).then(|| setup::root_problem(&path)).flatten() {
            Some(why) => self.problem = why,
            // The usual place in its own spelling: the installer compares it.
            None => self.chosen = Some(if usual { self.default.clone() } else { path }),
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.visuals().dark_mode, UserSettings::default().accent);
        egui::Frame::new().inner_margin(20).show(ui, |ui| {
            let title = format!("OmniTune {} {}", product::VERSION, self.word("installieren", "setup"));
            widgets::title(ui, &p, &title, 18.0);
            ui.add_space(8.0);
            let asked = ui.label(self.word(
                "Wohin soll OmniTune? Programm und Daten liegen dort zusammen in einem Ordner.",
                "Where should OmniTune go? Program and data stay together in one folder.",
            ));
            ui.add_space(4.0);
            widgets::quiet(ui, &p, self.word(
                "Liegt er außerhalb von „Programme“, dürfen den Ordner darüber danach nur noch Administratoren umbenennen oder löschen. Sein Inhalt behält seine Rechte. Bei großen Ordnern kann das einige Minuten dauern.",
                "Outside “Program Files”, only administrators can rename or delete the folder above it afterwards. What is inside keeps its rights. For large folders this can take some minutes.",
            ));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let width = ui.available_width() - 110.0;
                let field = ui.add(egui::TextEdit::singleline(&mut self.text).desired_width(width));
                if field.labelled_by(asked.id).changed() {
                    self.problem.clear();
                }
                if widgets::button(ui, self.word("Ordner…", "Browse…"), true).clicked()
                    && let Some(picked) = setup::pick_folder()
                    && let Some(root) = setup::resolve_root(&picked.display().to_string())
                {
                    self.text = root.display().to_string();
                    self.problem.clear();
                }
            });
            ui.label(RichText::new(&self.problem).color(p.severity(omni_core::Severity::Critical).0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                let keep = self.word("Standard (Programme)", "Default (Program Files)");
                if widgets::button(ui, keep, true).clicked() {
                    self.chosen = Some(self.default.clone());
                }
                let install = self.word("Installieren", "Install");
                if widgets::primary(ui, &p, install, true).clicked()
                    || ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    self.accept();
                }
            });
        });
    }
}

struct Window {
    question: Question,
    out: Rc<RefCell<Option<PathBuf>>>,
    since: Instant,
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.question.show(ui);
        if let Some(path) = &self.question.chosen {
            *self.out.borrow_mut() = Some(path.clone());
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        } else if self.since.elapsed() > TIMEOUT {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
}

/// `None` if the window was closed, nobody answered or it could not open (no graphics): the usual
/// place is used then and the question comes again next time.
pub fn ask(suggestion: &Path) -> Option<PathBuf> {
    let out = Rc::new(RefCell::new(None));
    let kept = out.clone();
    let question = Question::new(omni_sys::store::system_language(), suggestion, setup::default_target());
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(product::NAME)
            .with_icon(crate::icon())
            .with_inner_size([580.0, 270.0])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_always_on_top()
            .with_active(true),
        centered: true,
        ..Default::default()
    };
    let _ = eframe::run_native(
        product::NAME,
        options,
        Box::new(move |cc| {
            theme::fonts(&cc.egui_ctx);
            theme::apply(&cc.egui_ctx, &UserSettings::default());
            Ok(Box::new(Window { question, out: kept, since: Instant::now() }))
        }),
    );
    out.borrow_mut().take()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn harness(suggestion: &str) -> Harness<'static, Question> {
        let question = Question::new(Lang::De, Path::new(suggestion), setup::default_target());
        let mut ready = false;
        let mut harness = Harness::builder().with_size([580.0, 270.0]).build_ui_state(
            move |ui, q: &mut Question| {
                // Fonts take effect in the next frame.
                if ready {
                    q.show(ui);
                } else {
                    theme::fonts(ui.ctx());
                    theme::apply(ui.ctx(), &UserSettings::default());
                    ready = true;
                }
            },
            question,
        );
        harness.run_steps(3);
        harness.run_steps(3);
        harness
    }

    #[test]
    fn the_usual_place_needs_one_click() {
        let mut h = harness(r"D:\Installationen\OmniTune");
        h.get_by_label("Standard (Programme)").click();
        h.run_steps(3);
        assert_eq!(h.state().chosen, Some(setup::default_target()));
    }

    #[test]
    fn a_folder_that_will_not_do_is_explained() {
        let mut h = harness("relative");
        h.get_by_label("Installieren").click();
        h.run_steps(3);
        assert_eq!(h.state().chosen, None);
        assert!(h.state().problem.contains("vollen Pfad"));
    }

    #[test]
    fn picture() {
        let Some(dir) = std::env::var_os("OMNI_SNAPSHOT_DIR") else { return };
        let mut h = harness(r"D:\Installationen\OmniTune");
        h.run_steps(3);
        h.render().unwrap().save(Path::new(&dir).join("Setup.png")).unwrap();
    }
}
