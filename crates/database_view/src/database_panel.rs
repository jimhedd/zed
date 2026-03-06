use anyhow::Context as _;
use collections::HashSet;
use gpui::{
    Action, AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle,
    Focusable, ParentElement, Render, SharedString, Styled, WeakEntity, Window,
};
use settings::Settings;
use std::sync::Arc;
use ui::{
    prelude::*, Tooltip,
};
use workspace::{
    Panel, Workspace,
    dock::{DockPosition, PanelEvent},
};

use crate::connection::{ConnectionManager, ConnectionManagerEvent, PostgresConnection};
use crate::database_panel_settings::{DatabaseConnectionConfig, DatabasePanelSettings};
use crate::schema::{DatabaseSchema, SchemaInfo, SchemaTreeEntry, flatten_schema};
use crate::sql_query_view::SqlQueryView;
use crate::{NewSqlQuery, RefreshSchema};

const DATABASE_PANEL_KEY: &str = "DatabasePanel";

pub struct DatabasePanel {
    fs: Arc<dyn fs::Fs>,
    connection_manager: Entity<ConnectionManager>,
    database_schemas: Vec<DatabaseSchema>,
    visible_entries: Vec<SchemaTreeEntry>,
    expanded_entries: HashSet<String>,
    focus_handle: FocusHandle,
    width: Option<Pixels>,
    loading_count: usize,
    workspace: WeakEntity<Workspace>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl DatabasePanel {
    pub fn new(workspace: &Workspace, _window: &mut Window, cx: &mut Context<Workspace>) -> Entity<Self> {
        let connection_manager = cx.new(|cx| ConnectionManager::new(cx));
        let fs = workspace.app_state().fs.clone();

        cx.new(|cx| {
            let subscription = cx.subscribe(
                &connection_manager,
                |this: &mut Self, _manager, event, cx| match event {
                    ConnectionManagerEvent::ConnectionStateChanged { .. } => {
                        this.rebuild_visible_entries(cx);
                        cx.notify();
                    }
                    ConnectionManagerEvent::SchemaUpdated(_) => {
                        this.rebuild_visible_entries(cx);
                        cx.notify();
                    }
                },
            );

            let mut panel = Self {
                fs,
                connection_manager,
                database_schemas: Vec::new(),
                visible_entries: Vec::new(),
                expanded_entries: HashSet::default(),
                focus_handle: cx.focus_handle(),
                width: None,
                loading_count: 0,
                workspace: workspace.weak_handle(),
                _subscriptions: vec![subscription],
            };
            panel.rebuild_visible_entries(cx);
            panel
        })
    }

    pub async fn load(
        workspace: WeakEntity<Workspace>,
        mut cx: gpui::AsyncWindowContext,
    ) -> anyhow::Result<Entity<Self>> {
        workspace.update_in(&mut cx, |workspace, window, cx| {
            Self::new(workspace, window, cx)
        })
    }

    fn rebuild_visible_entries(&mut self, cx: &App) {
        self.visible_entries.clear();

        for schema in &self.database_schemas {
            let entries = flatten_schema(schema, &self.expanded_entries);
            self.visible_entries.extend(entries);
        }

        let configs = self.connection_configs(cx);
        for config in &configs {
            let has_schema = self
                .database_schemas
                .iter()
                .any(|s| s.connection_name == config.name);
            if !has_schema {
                self.visible_entries.push(SchemaTreeEntry::Connection {
                    name: config.name.clone(),
                });
                let is_connected = self.connection_manager.read(cx).is_connected(&config.name);
                if !is_connected {
                    self.visible_entries.push(SchemaTreeEntry::Error {
                        message: "Not connected".to_string(),
                        connection_name: config.name.clone(),
                    });
                }
            }
        }
    }

    fn connection_configs(&self, cx: &App) -> Vec<DatabaseConnectionConfig> {
        DatabasePanelSettings::get_global(cx).connections.clone()
    }

    fn toggle_expanded(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.expanded_entries.contains(key) {
            self.expanded_entries.remove(key);
        } else {
            self.expanded_entries.insert(key.to_string());
        }
        self.rebuild_visible_entries(cx);
        cx.notify();
    }

    fn connect_to(
        &mut self,
        config: DatabaseConnectionConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt_message = format!(
            "Connect to {}@{}:{}/{}?\n(v1: passwordless/trust auth only)",
            config.user,
            config.host,
            config.effective_port(),
            config.database
        );

        let prompt = window.prompt(
            gpui::PromptLevel::Info,
            &prompt_message,
            None,
            &["Connect", "Cancel"],
            cx,
        );

        let connection_manager = self.connection_manager.clone();

        cx.spawn(async move |this, cx| {
            let button_index = prompt.await.context("Connection prompt dismissed")?;
            if button_index != 0 {
                return anyhow::Ok(());
            }

            log::info!(
                "Connecting to database: {} ({}@{}:{})",
                config.name,
                config.user,
                config.host,
                config.effective_port()
            );

            // v1: window.prompt returns a button index, not text input,
            // so password-based auth is not supported yet
            let password = String::new();

            let connect_task = cx.update(|cx| {
                PostgresConnection::connect(config.clone(), password, cx)
            });

            match connect_task.await {
                Ok((client, connection, config_clone)) => {
                    cx.update(|cx| {
                        let pg_connection =
                            PostgresConnection::from_parts(client, connection, config_clone.clone(), cx);
                        connection_manager.update(cx, |manager, cx| {
                            manager.add_connection(config_clone.name.clone(), pg_connection, cx);
                        });
                    });

                    this.update(cx, |panel, cx| {
                        panel.refresh_schema_for(&config.name, cx);
                    })?;
                }
                Err(error) => {
                    log::error!("Failed to connect to {}: {}", config.name, error);
                    this.update(cx, |panel, cx| {
                        panel.rebuild_visible_entries(cx);
                        cx.notify();
                    })?;
                }
            }

            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn refresh_schema_for(&mut self, connection_name: &str, cx: &mut Context<Self>) {
        let connection_manager = self.connection_manager.clone();
        let connection_name = connection_name.to_string();
        self.loading_count += 1;
        cx.notify();

        log::info!("Refreshing schema for connection: {}", connection_name);

        cx.spawn(async move |this, cx| {
            let result = async {
                let schemas_task = {
                    let conn_name = connection_name.clone();
                    connection_manager.read_with(cx, |manager, cx| {
                        manager
                            .get_connection(&conn_name)
                            .map(|conn| conn.fetch_schemas(cx))
                    })
                };

                let Some(schemas_task) = schemas_task else {
                    return anyhow::Ok(None);
                };

                let schemas: Vec<SchemaInfo> = schemas_task.await?;

                let mut full_schemas = Vec::new();
                for schema_info in schemas {
                    let tables_task = {
                        let schema_name = schema_info.name.clone();
                        let conn_name = connection_name.clone();
                        connection_manager.read_with(cx, |manager, cx| {
                            manager
                                .get_connection(&conn_name)
                                .map(|conn| conn.fetch_tables(&schema_name, cx))
                        })
                    };

                    let tables: Vec<crate::schema::TableInfo> = if let Some(task) = tables_task {
                        task.await.inspect_err(|error| {
                            log::error!("Failed to fetch tables for schema {}: {}", schema_info.name, error);
                        }).unwrap_or_default()
                    } else {
                        Vec::new()
                    };

                    let mut full_tables = Vec::new();
                    for table_info in tables {
                        let columns_task = {
                            let schema_name = table_info.schema.clone();
                            let table_name = table_info.name.clone();
                            let conn_name = connection_name.clone();
                            connection_manager.read_with(cx, |manager, cx| {
                                manager
                                    .get_connection(&conn_name)
                                    .map(|conn| conn.fetch_columns(&schema_name, &table_name, cx))
                            })
                        };

                        let columns: Vec<crate::schema::ColumnInfo> = if let Some(task) = columns_task {
                            task.await.inspect_err(|error| {
                                log::error!("Failed to fetch columns for {}.{}: {}", table_info.schema, table_info.name, error);
                            }).unwrap_or_default()
                        } else {
                            Vec::new()
                        };

                        full_tables.push(crate::schema::TableInfo {
                            name: table_info.name,
                            schema: table_info.schema,
                            columns,
                        });
                    }

                    full_schemas.push(SchemaInfo {
                        name: schema_info.name,
                        tables: full_tables,
                    });
                }

                anyhow::Ok(Some(full_schemas))
            }
            .await;

            this.update(cx, |panel, cx| {
                match result {
                    Ok(Some(full_schemas)) => {
                        panel
                            .database_schemas
                            .retain(|s| s.connection_name != connection_name);
                        panel.database_schemas.push(DatabaseSchema {
                            connection_name: connection_name.clone(),
                            schemas: full_schemas,
                        });
                        panel.expanded_entries.insert(format!("conn:{}", connection_name));
                        log::info!("Schema refresh complete for: {}", connection_name);
                    }
                    Ok(None) => {
                        log::warn!("Connection not found during schema refresh: {}", connection_name);
                    }
                    Err(error) => {
                        log::error!("Schema refresh failed for {}: {}", connection_name, error);
                    }
                }
                panel.loading_count = panel.loading_count.saturating_sub(1);
                panel.rebuild_visible_entries(cx);
                cx.notify();
            })?;

            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn open_sql_query_for_table(
        &mut self,
        connection_name: &str,
        schema_name: &str,
        table_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial_query = format!(
            "SELECT * FROM \"{}\".\"{}\" LIMIT 100",
            schema_name.replace('"', "\"\""),
            table_name.replace('"', "\"\""),
        );
        self.open_sql_query(connection_name, Some(&initial_query), window, cx);
    }

    fn open_sql_query(
        &mut self,
        connection_name: &str,
        initial_sql: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connection_manager = self.connection_manager.clone();
        let connection_name = connection_name.to_string();
        let initial_sql = initial_sql.map(|s| s.to_string());

        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| {
                let sql_query_view = cx.new(|cx| {
                    SqlQueryView::new(
                        connection_name,
                        connection_manager,
                        initial_sql,
                        window,
                        cx,
                    )
                });
                workspace.add_item_to_active_pane(
                    Box::new(sql_query_view),
                    None,
                    true,
                    window,
                    cx,
                );
            });
        }
    }

    fn handle_entry_click(
        &mut self,
        index: usize,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.visible_entries.get(index).cloned() else {
            return;
        };

        match &entry {
            SchemaTreeEntry::Table {
                name,
                schema_name,
                connection_name,
            } => {
                if click_count == 2 {
                    self.open_sql_query_for_table(connection_name, schema_name, name, window, cx);
                } else {
                    self.toggle_expanded(&entry.key(), cx);
                }
            }
            SchemaTreeEntry::Connection { name } => {
                if click_count == 2 {
                    let configs = self.connection_configs(cx);
                    if let Some(config) = configs.into_iter().find(|c| &c.name == name) {
                        if !self.connection_manager.read(cx).is_connected(name) {
                            self.connect_to(config, window, cx);
                        }
                    }
                } else {
                    self.toggle_expanded(&entry.key(), cx);
                }
            }
            SchemaTreeEntry::Schema { .. } => {
                self.toggle_expanded(&entry.key(), cx);
            }
            _ => {}
        }
    }

    fn render_entry(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(entry) = self.visible_entries.get(index) else {
            return div().into_any_element();
        };

        let key = entry.key();
        let label_text = entry.label();
        let depth = entry.depth();
        let is_expandable = entry.is_expandable();
        let is_expanded = self.expanded_entries.contains(&key);
        let is_muted = matches!(entry, SchemaTreeEntry::NoTables { .. } | SchemaTreeEntry::Error { .. });

        let indent = px(depth as f32 * 16.0);
        let element_id = SharedString::from(format!("db-entry-{}", index));

        h_flex()
            .id(element_id)
            .pl(indent)
            .w_full()
            .h(px(24.0))
            .cursor_pointer()
            .hover(|style| style.bg(cx.theme().colors().element_hover))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                this.handle_entry_click(index, event.click_count(), window, cx);
            }))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .when(is_expandable, |this: Div| {
                        let icon = if is_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        };
                        this.child(
                            Icon::new(icon)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                    })
                    .when(!is_expandable, |this: Div| {
                        this.ml(px(16.0))
                    })
                    .child(self.render_entry_icon(entry, cx))
                    .child(
                        Label::new(SharedString::from(label_text))
                            .size(LabelSize::Small)
                            .when(is_muted, |this| this.color(Color::Muted)),
                    ),
            )
            .into_any_element()
    }

    fn render_entry_icon(&self, entry: &SchemaTreeEntry, cx: &App) -> impl IntoElement {
        let icon = match entry {
            SchemaTreeEntry::Connection { name } => {
                let is_connected = self.connection_manager.read(cx).is_connected(name);
                if is_connected {
                    IconName::DatabaseZap
                } else {
                    IconName::Disconnected
                }
            }
            SchemaTreeEntry::Schema { .. } => IconName::Folder,
            SchemaTreeEntry::Table { .. } => IconName::ListTree,
            SchemaTreeEntry::Column { .. } => IconName::Hash,
            SchemaTreeEntry::NoTables { .. } => IconName::Info,
            SchemaTreeEntry::Error { .. } => IconName::Warning,
        };

        Icon::new(icon)
            .size(IconSize::XSmall)
            .color(Color::Muted)
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_connections = !self.connection_configs(cx).is_empty();

        h_flex()
            .px_2()
            .py_1()
            .w_full()
            .justify_between()
            .child(
                Label::new("Database")
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .child(
                h_flex()
                    .gap_1()
                    .when(has_connections, |this: Div| {
                        this.child(
                            IconButton::new("refresh-schema", IconName::ArrowCircle)
                                .icon_size(IconSize::Small)
                                .tooltip(Tooltip::text("Refresh Schema"))
                                .on_click(cx.listener(|this, _event, _window, cx| {
                                    let names = this.connection_manager.read(cx).connection_names();
                                    for name in names {
                                        this.refresh_schema_for(&name, cx);
                                    }
                                })),
                        )
                    })
                    .child(
                        IconButton::new("new-sql-query", IconName::Plus)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text("New SQL Query"))
                            .disabled(!has_connections)
                            .on_click(cx.listener(|this, _event, window, cx| {
                                let configs = this.connection_configs(cx);
                                if let Some(first) = configs.first() {
                                    this.open_sql_query(&first.name, None, window, cx);
                                }
                            })),
                    ),
            )
    }
}

impl Focusable for DatabasePanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for DatabasePanel {}

impl Panel for DatabasePanel {
    fn persistent_name() -> &'static str {
        "Database Panel"
    }

    fn panel_key() -> &'static str {
        DATABASE_PANEL_KEY
    }

    fn position(&self, _window: &Window, cx: &App) -> DockPosition {
        DatabasePanelSettings::get_global(cx).dock
    }

    fn position_is_valid(&self, position: DockPosition) -> bool {
        matches!(position, DockPosition::Left | DockPosition::Right)
    }

    fn set_position(
        &mut self,
        position: DockPosition,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        settings::update_settings_file(self.fs.clone(), cx, move |settings, _| {
            settings
                .database_panel
                .get_or_insert_default()
                .dock = Some(position.into());
        });
    }

    fn size(&self, _window: &Window, cx: &App) -> Pixels {
        self.width
            .unwrap_or(DatabasePanelSettings::get_global(cx).default_width)
    }

    fn set_size(&mut self, size: Option<Pixels>, _window: &mut Window, _cx: &mut Context<Self>) {
        self.width = size;
    }

    fn icon(&self, _window: &Window, cx: &App) -> Option<IconName> {
        DatabasePanelSettings::get_global(cx)
            .button
            .then_some(IconName::DatabaseZap)
    }

    fn icon_tooltip(&self, _window: &Window, cx: &App) -> Option<&'static str> {
        if DatabasePanelSettings::get_global(cx).button {
            Some("Database Panel")
        } else {
            None
        }
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(zed_actions::database_panel::ToggleFocus)
    }

    fn activation_priority(&self) -> u32 {
        4
    }

    fn set_active(&mut self, _active: bool, _window: &mut Window, _cx: &mut Context<Self>) {}
}

impl Render for DatabasePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entry_count = self.visible_entries.len();

        v_flex()
            .key_context("DatabasePanel")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .child(self.render_toolbar(cx))
            .child(
                v_flex()
                    .id("database-panel-entries")
                    .size_full()
                    .overflow_y_scroll()
                    .when(entry_count == 0, |this: gpui::Stateful<Div>| {
                        this.child(
                            v_flex()
                                .p_4()
                                .gap_2()
                                .child(
                                    Label::new("No database connections configured.")
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                )
                                .child(
                                    Label::new("Add connections in Settings > database_panel > connections")
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                ),
                        )
                    })
                    .when(entry_count > 0, |this: gpui::Stateful<Div>| {
                        this.children((0..entry_count).map(|index| {
                            self.render_entry(index, cx)
                        }))
                    })
                    .when(self.loading_count > 0, |this: gpui::Stateful<Div>| {
                        this.child(
                            h_flex()
                                .justify_center()
                                .p_4()
                                .child(Label::new("Loading...").color(Color::Muted)),
                        )
                    }),
            )
            .on_action(cx.listener(|this, _action: &NewSqlQuery, window, cx| {
                let configs = this.connection_configs(cx);
                if let Some(first) = configs.first() {
                    this.open_sql_query(&first.name, None, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _action: &RefreshSchema, _window, cx| {
                let names = this.connection_manager.read(cx).connection_names();
                for name in names {
                    this.refresh_schema_for(&name, cx);
                }
            }))
    }
}
