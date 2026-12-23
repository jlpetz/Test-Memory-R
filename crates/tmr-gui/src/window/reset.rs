use tmr::settings_file::PreferencesReset;

use super::*;

#[derive(Default)]
pub(super) enum State {
    #[default]
    Idle,
    Confirm(PreferencesReset),
    Saving,
    Finished(Result<Vec<PathBuf>, String>),
}

pub(crate) enum Action {
    Ask,
    Restore,
    Finished(Result<Vec<PathBuf>, String>),
}

impl Window {
    pub(super) fn edit_reset(&mut self, action: Action, context: &ComponentContext<Self>) {
        match action {
            Action::Ask
                if self.panel == Some(Panel::Settings)
                    && self.settings_page == P::GeneralSettings
                    && self.can_edit()
                    && !self.start_after_recovery_check
                    && matches!(self.reset, State::Idle) =>
            {
                self.reset = PreferencesReset::current().map_or_else(|error| State::Finished(Err(error)), State::Confirm);
            }
            Action::Restore if self.panel == Some(Panel::Settings) && self.can_edit() && matches!(self.reset, State::Confirm(_)) => {
                if let State::Confirm(plan) = std::mem::replace(&mut self.reset, State::Saving) {
                    context.spawn_background(move |_| Message::ResetSettings(Action::Finished(plan.restore())));
                }
            }
            Action::Finished(result) if matches!(self.reset, State::Saving) => {
                if result.is_ok() {
                    let (settings, problems) = Settings::load();
                    self.settings = settings;
                    self.settings.allow_admin = tmr::home::window_consent();
                    self.settings.allow_unprotected = tmr::home::unprotected_consent();
                    self.launch_allows_admin = context.input().0.iter().any(|arg| arg == "--allow-admin");
                    self.settings_pending = false;
                    self.settings_save_error = None;
                    self.windows_language = system_language();
                    self.language = self.launch_language.unwrap_or(self.settings.language).resolve(self.windows_language);
                    self.model.errors.extend(problems);
                    self.model.args.clear();
                    self.refresh_cpus(context, true);
                    self.notifications.preferences_restored();
                    self.integration_preview.reset(&self.settings.integrations);
                    self.integration_preview.feeds_edited = self.model.session_over();
                    self.integration_preview.recorder_edited = self.model.session_over();
                    self.check_integrations(context);
                }
                self.reset = State::Finished(result);
            }
            _ => {}
        }
    }

    pub(super) fn reset_dialog(&self, context: &ViewContext<Self>) -> ContentDialog {
        let open = !matches!(self.reset, State::Idle)
            && !self.model.large_pages_pending()
            && self.admin_answer.is_none()
            && self.calibration_question.is_none();
        let dialog = ContentDialog::new()
            .title(self.tr(P::RestoreDefaults))
            .close_button_text(self.tr(P::Close))
            .is_open(open)
            .on_closed(context.callback(|_: ContentDialogResult| Message::ClosePanel(Panel::Settings)));
        match &self.reset {
            State::Confirm(plan) => {
                let mut scope = format!(
                    "{}\n\n{}\n{}\n{}",
                    self.tr(P::RestoreScope),
                    plan.window().display(),
                    tmr::settings_file::backup_of(plan.window()).display(),
                    plan.notifications().display()
                );
                if let Some(path) = plan.admin_consent() {
                    scope.push_str(&format!("\n\n{}\n{}", self.tr(P::RestoreAdmin), path.display()));
                }
                if let Some(path) = plan.unprotected_consent() {
                    scope.push_str(&format!("\n\n{}\n{}", self.tr(P::RestoreUnprotected), path.display()));
                }
                let style = self.style();
                let restore = style
                    .button(Button::new(), self.tr(P::RestoreDefaults), ButtonStyle::Default)
                    .on_click(context.callback(|()| Message::ResetSettings(Action::Restore)));
                dialog.close_button_text(self.tr(P::Cancel)).default_button(ContentDialogButton::Close).content(style.surface(
                    StackPanel::new().spacing(style.appearance.item_spacing).children((selectable_dialog_text(style, &scope), restore)),
                ))
            }
            State::Saving => dialog.close_button_text("").content(ProgressRing::new().is_active(true)),
            State::Finished(Ok(copies)) => {
                let mut report = self.tr(P::PreferencesRestored).to_owned();
                if !copies.is_empty() {
                    report.push_str(&format!("\n\n{}", self.tr(P::RecoveryCopies)));
                    for path in copies {
                        report.push_str(&format!("\n{}", path.display()));
                    }
                }
                dialog.content(self.style().surface(selectable_dialog_text(self.style(), &report)))
            }
            State::Finished(Err(error)) => dialog.content(self.style().surface(selectable_dialog_text(self.style(), error))),
            State::Idle => dialog.content(self.style().text()),
        }
    }
}
