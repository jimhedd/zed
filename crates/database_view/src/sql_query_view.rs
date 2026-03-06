use std::time::Instant;

use editor::Editor;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    ParentElement, Render, SharedString, Styled, Task, Window,
};
use settings::Settings;
use ui::{
    prelude::*, Table, TableInteractionState,
};
use workspace::item::{Item, ItemEvent};

use crate::connection::ConnectionManager;
use crate::database_panel_settings::DatabasePanelSettings;
use crate::query_results::QueryResults;
use crate::ExecuteQuery;

pub struct SqlQueryView {
    connection_name: String,
    connection_manager: Entity<ConnectionManager>,
    sql_editor: Entity<Editor>,
    results: Option<QueryResults>,
    table_interaction_state: Entity<TableInteractionState>,
    executing: bool,
    execution_task: Option<Task<anyhow::Result<()>>>,
    focus_handle: FocusHandle,
}

impl SqlQueryView {
    pub fn new(
        connection_name: String,
        connection_manager: Entity<ConnectionManager>,
        initial_sql: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sql_editor = cx.new(|cx| {
            let mut editor = Editor::multi_line(window, cx);
            editor.set_placeholder_text("Enter SQL query...", window, cx);
            if let Some(sql) = initial_sql {
                editor.set_text(sql, window, cx);
            }
            editor
        });

        let table_interaction_state = cx.new(|cx| TableInteractionState::new(cx));

        Self {
            connection_name,
            connection_manager,
            sql_editor,
            results: None,
            table_interaction_state,
            executing: false,
            execution_task: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn execute_query(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.executing {
            return;
        }

        let sql = self.sql_editor.read(cx).text(cx);
        if sql.trim().is_empty() {
            return;
        }

        self.executing = true;
        cx.notify();

        let connection_manager = self.connection_manager.clone();
        let connection_name = self.connection_name.clone();
        let max_result_rows = DatabasePanelSettings::get_global(cx).max_result_rows;

        let task = cx.spawn(async move |this, cx| {
            let start = Instant::now();

            let query_task_result = connection_manager.read_with(cx, |manager, cx| {
                manager.query(&connection_name, &sql, cx)
            });

            let execution_time_ms = start.elapsed().as_millis();

            let results = match query_task_result {
                Ok(task) => {
                    match task.await {
                        Ok(rows) => QueryResults::from_rows(&rows, max_result_rows, start.elapsed().as_millis()),
                        Err(error) => {
                            log::error!("Query execution failed: {}", error);
                            QueryResults::from_error(error.to_string(), start.elapsed().as_millis())
                        }
                    }
                }
                Err(error) => {
                    log::error!("Query setup failed: {}", error);
                    QueryResults::from_error(error.to_string(), execution_time_ms)
                }
            };

            this.update(cx, |view, cx| {
                view.results = Some(results);
                view.executing = false;
                cx.notify();
            })?;

            anyhow::Ok(())
        });

        self.execution_task = Some(task);
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .px_2()
            .py_1()
            .w_full()
            .justify_between()
            .items_center()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(IconName::DatabaseZap)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(
                        Label::new(SharedString::from(self.connection_name.clone()))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("execute-query", "Execute")
                            .style(ButtonStyle::Filled)
                            .label_size(LabelSize::Small)
                            .disabled(self.executing)
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.execute_query(window, cx);
                            })),
                    ),
            )
    }

    fn render_results(&self, _cx: &mut Context<Self>) -> impl IntoElement {
        let Some(results) = &self.results else {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    Label::new("Execute a query to see results")
                        .color(Color::Muted)
                        .size(LabelSize::Small),
                )
                .into_any_element();
        };

        if let Some(error) = &results.error {
            return v_flex()
                .p_4()
                .size_full()
                .child(
                    Label::new(SharedString::from(format!("Error: {}", error)))
                        .color(Color::Error)
                        .size(LabelSize::Small),
                )
                .into_any_element();
        }

        if results.columns.is_empty() {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    Label::new(results.status_text())
                        .color(Color::Muted)
                        .size(LabelSize::Small),
                )
                .into_any_element();
        }

        let num_cols = results.columns.len();
        let row_count = results.rows.len();
        let results_clone = results.clone();
        let status_text = results.status_text();
        let truncated = results.truncated;

        let headers: Vec<AnyElement> = results
            .columns
            .iter()
            .map(|col| {
                Label::new(SharedString::from(col.name.clone()))
                    .size(LabelSize::Small)
                    .weight(gpui::FontWeight::BOLD)
                    .into_any_element()
            })
            .collect();

        v_flex()
            .size_full()
            .child(
                Table::new(num_cols)
                    .header(headers)
                    .striped()
                    .interactable(&self.table_interaction_state)
                    .uniform_list("query-results-list", row_count, move |range, _window, _cx| {
                        range
                            .map(|row_index| {
                                results_clone
                                    .rows
                                    .get(row_index)
                                    .map(|row| {
                                        row.iter()
                                            .map(|cell| {
                                                let is_null = cell == "NULL";
                                                Label::new(SharedString::from(cell.clone()))
                                                    .size(LabelSize::Small)
                                                    .when(is_null, |label| {
                                                        label.color(Color::Muted)
                                                    })
                                                    .into_any_element()
                                            })
                                            .collect::<Vec<AnyElement>>()
                                    })
                                    .unwrap_or_default()
                            })
                            .collect()
                    }),
            )
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .w_full()
                    .justify_between()
                    .child(
                        Label::new(SharedString::from(status_text))
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    )
                    .when(truncated, |this: Div| {
                        this.child(
                            Label::new("Results truncated")
                                .size(LabelSize::XSmall)
                                .color(Color::Warning),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Focusable for SqlQueryView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<ItemEvent> for SqlQueryView {}

impl Item for SqlQueryView {
    type Event = ItemEvent;

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        SharedString::from(format!("SQL: {}", self.connection_name))
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<ui::Icon> {
        Some(Icon::new(IconName::DatabaseZap).size(IconSize::Small))
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(*event);
    }
}

impl Render for SqlQueryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("SqlQueryView")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().editor_background)
            .child(self.render_toolbar(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_h(px(100.0))
                    .max_h(px(300.0))
                    .border_b_1()
                    .border_color(cx.theme().colors().border)
                    .child(self.sql_editor.clone()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h(px(100.0))
                    .child(self.render_results(cx)),
            )
            .on_action(cx.listener(|this, _action: &ExecuteQuery, window, cx| {
                this.execute_query(window, cx);
            }))
    }
}
