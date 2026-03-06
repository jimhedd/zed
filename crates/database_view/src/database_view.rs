mod connection;
pub mod database_panel;
mod database_panel_settings;
mod query_results;
mod schema;
mod sql_query_view;

pub use database_panel::DatabasePanel;

use database_panel_settings::DatabasePanelSettings;
use gpui::{actions, App};
use settings::Settings;
use workspace::Workspace;

actions!(database_view, [NewSqlQuery, ExecuteQuery, RefreshSchema]);

pub fn init(cx: &mut App) {
    DatabasePanelSettings::register(cx);

    cx.observe_new(|workspace: &mut Workspace, _window, _cx| {
        workspace.register_action(|workspace, _: &zed_actions::database_panel::ToggleFocus, window, cx| {
            workspace.toggle_panel_focus::<DatabasePanel>(window, cx);
        });
        workspace.register_action(|workspace, _: &zed_actions::database_panel::Toggle, window, cx| {
            if !workspace.toggle_panel_focus::<DatabasePanel>(window, cx) {
                workspace.close_panel::<DatabasePanel>(window, cx);
            }
        });
    })
    .detach();
}
