//! Settings mouse-press handling, moved verbatim out of
//! `settings_controller.rs` (v1.20.21 P1-5 file-budget split: the file sat
//! 4 lines under its 1050-line allowlist ceiling, so the handler's body
//! became the `mouse_press/` submodule that absorbs the new sub-target
//! match arms — `modal.rs` precedent).

use super::*;

impl App {
    pub(crate) fn handle_settings_mouse_press(&mut self, x: f32, y: f32) {
        use crate::settings_component::SettingsTarget;

        match self.settings_target_at(x, y) {
            Some(SettingsTarget::SidebarCategory(tab)) => {
                if self.settings.tab != tab {
                    self.settings.tab = tab;
                    self.settings.selection = 0;
                    self.settings.scroll_offset = 0;
                }
                if self.settings_is_narrow() {
                    self.settings.drill_down = true;
                }
                self.request_redraw();
            }
            Some(SettingsTarget::Theme(i)) => {
                self.settings.selection = i;
                self.apply_settings_selection();
                self.request_redraw();
            }
            Some(SettingsTarget::ContentRow(row)) => {
                self.settings.selection = row.min(self.settings_tab_row_count().saturating_sub(1));
                self.request_redraw();
            }
            // v1.20.21: in-row sub targets. Clicking any sub-zone also
            // selects the row — `adjust_settings_value` acts on the
            // SELECTION, so a stepper on an unselected row must move the
            // selection to ITS row first (same clamp as the ContentRow arm).
            Some(SettingsTarget::ContentStepperDown(row)) => {
                self.settings.selection = row.min(self.settings_tab_row_count().saturating_sub(1));
                self.adjust_settings_value(-1);
                self.request_redraw();
            }
            Some(SettingsTarget::ContentStepperUp(row)) => {
                self.settings.selection = row.min(self.settings_tab_row_count().saturating_sub(1));
                self.adjust_settings_value(1);
                self.request_redraw();
            }
            Some(SettingsTarget::ContentValueZone(row)) => {
                self.settings.selection = row.min(self.settings_tab_row_count().saturating_sub(1));
                // Number/Enum rows step +1 (点值区=步进 +1, cycling the next
                // enum entry); Bool rows derive the delta from the CURRENT
                // value — the pure decision core lives in
                // `value_zone_click_delta` (review P1-2 rationale there).
                let delta = crate::settings_validation::value_zone_click_delta(
                    &self.settings.draft,
                    self.settings.tab,
                    row,
                    self.settings_appearance_theme_count(),
                );
                self.adjust_settings_value(delta);
                self.request_redraw();
            }
            Some(SettingsTarget::CloseButton) => {
                self.close_settings();
                self.request_redraw();
            }
            Some(SettingsTarget::SaveButton) => {
                self.save_settings_draft(true);
                self.request_redraw();
            }
            Some(SettingsTarget::ApplyButton) => {
                self.save_settings_draft(false);
                self.request_redraw();
            }
            // v1.5.1: Profile toolbar clicks. The index is into the
            // per-frame sorted profile view (Base at 0, profiles at 1..).
            // Out-of-bounds is a no-op (the view may have shrunk between
            // the hit test and this dispatch).
            Some(SettingsTarget::ProfileEntry(i)) => {
                self.handle_profile_entry_click(i);
                self.request_redraw();
            }
            Some(SettingsTarget::ProfileCreate) => {
                self.handle_profile_create_click();
                self.request_redraw();
            }
            Some(SettingsTarget::ProfileDelete) => {
                self.handle_profile_delete_click();
                self.request_redraw();
            }
            // v1.5.2: Advanced → Import/Export action rows. Click triggers
            // the same flow as Enter (see `handle_settings_key`). The draft
            // is NOT saved first — Import replaces the config atomically,
            // and Export reads from the on-disk source file, not the draft.
            Some(SettingsTarget::AdvancedImport) => {
                self.settings.selection = 2;
                if let Err(e) = self.import_config_interactive() {
                    warn!(error = %e, "Settings: import panel failed");
                }
                self.request_redraw();
            }
            Some(SettingsTarget::AdvancedExport) => {
                self.settings.selection = 3;
                if let Err(e) = self.export_config_interactive() {
                    warn!(error = %e, "Settings: export panel failed");
                }
                self.request_redraw();
            }
            // v1.8.3: LocalAi → "Test Connection" action row. Click selects
            // row 7 and spawns a `/api/tags` refresh against the draft
            // config (without saving first). Same flow as Enter on row 7.
            Some(SettingsTarget::LocalAiTestConnection) => {
                self.settings.selection = 7;
                self.test_ai_connection_from_draft();
                self.request_redraw();
            }
            // v1.13.0: Update → "Check Now" action row. Click selects row 2
            // and runs a one-shot Sparkle check (no draft save — LocalAi
            // row-7 flow).
            Some(SettingsTarget::UpdateCheckNow) => {
                self.settings.selection = 2;
                crate::updater::check_for_updates();
                self.request_redraw();
            }
            None if !self.point_inside_settings_box(x, y) => {
                self.close_settings();
                self.request_redraw();
            }
            None => {}
        }
    }
}
