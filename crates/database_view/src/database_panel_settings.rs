use gpui::Pixels;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use settings::{RegisterSetting, Settings};
use ui::px;
use workspace::dock::DockPosition;

#[derive(Debug, Clone, PartialEq, RegisterSetting)]
pub struct DatabasePanelSettings {
    pub button: bool,
    pub dock: DockPosition,
    pub default_width: Pixels,
    pub max_result_rows: usize,
    pub connections: Vec<DatabaseConnectionConfig>,
}

impl Settings for DatabasePanelSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let database_panel = content.database_panel.clone().unwrap_or_default();
        let connections = database_panel
            .connections
            .unwrap_or_default()
            .into_iter()
            .filter_map(|conn_content| {
                Some(DatabaseConnectionConfig {
                    name: conn_content.name?,
                    host: conn_content.host?,
                    port: conn_content.port,
                    database: conn_content.database?,
                    user: conn_content.user?,
                })
            })
            .collect();
        Self {
            button: database_panel.button.unwrap_or(true),
            dock: database_panel
                .dock
                .map(Into::into)
                .unwrap_or(DockPosition::Right),
            default_width: px(database_panel.default_width.unwrap_or(300.0)),
            max_result_rows: database_panel.max_result_rows.unwrap_or(10000),
            connections,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct DatabaseConnectionConfig {
    pub name: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub database: String,
    pub user: String,
}

impl DatabaseConnectionConfig {
    pub fn effective_port(&self) -> u16 {
        self.port.unwrap_or(5432)
    }
}
