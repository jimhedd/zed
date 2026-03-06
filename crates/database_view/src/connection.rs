use anyhow::{Context as _, anyhow};
use collections::HashMap;
use gpui::{App, AppContext as _, Context, EventEmitter, Task};
use gpui_tokio::Tokio;
use std::sync::Arc;
use std::time::Duration;
use tokio_postgres::{Client, NoTls, config::Config};

use crate::database_panel_settings::DatabaseConnectionConfig;
use crate::schema::{ColumnInfo, SchemaInfo, TableInfo};

const CONNECTION_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    #[allow(dead_code)]
    Disconnected,
    #[allow(dead_code)]
    Connecting,
    Connected,
    #[allow(dead_code)]
    Error(String),
}

pub struct PostgresConnection {
    client: Arc<Client>,
    _connection_task: Task<()>,
    pub state: ConnectionState,
    #[allow(dead_code)]
    pub config: DatabaseConnectionConfig,
}

pub type ConnectResult = (
    Client,
    tokio_postgres::Connection<tokio_postgres::Socket, tokio_postgres::tls::NoTlsStream>,
    DatabaseConnectionConfig,
);

impl PostgresConnection {
    pub fn connect(
        config: DatabaseConnectionConfig,
        password: String,
        cx: &App,
    ) -> Task<anyhow::Result<ConnectResult>> {
        let mut pg_config = Config::new();
        pg_config.host(&config.host);
        pg_config.port(config.effective_port());
        pg_config.dbname(&config.database);
        pg_config.user(&config.user);
        pg_config.password(&password);
        pg_config.connect_timeout(CONNECTION_TIMEOUT);

        Tokio::spawn_result(cx, async move {
            let (client, connection) = pg_config
                .connect(NoTls)
                .await
                .context("Failed to connect to PostgreSQL")?;

            Ok((client, connection, config))
        })
    }

    pub fn from_parts(
        client: Client,
        connection: tokio_postgres::Connection<tokio_postgres::Socket, tokio_postgres::tls::NoTlsStream>,
        config: DatabaseConnectionConfig,
        cx: &App,
    ) -> Self {
        let connection_task = Tokio::spawn(cx, async move {
            if let Err(error) = connection.await {
                log::error!("PostgreSQL connection error: {}", error);
            }
        });

        let _connection_task = cx.background_spawn(async move {
            match connection_task.await {
                Ok(()) => {}
                Err(error) => {
                    log::error!("PostgreSQL connection task error: {}", error);
                }
            }
        });

        Self {
            client: Arc::new(client),
            _connection_task,
            state: ConnectionState::Connected,
            config,
        }
    }

    pub fn query(
        &self,
        sql: &str,
        cx: &App,
    ) -> Task<anyhow::Result<Vec<tokio_postgres::Row>>> {
        let sql = sql.to_string();
        let client = self.client.clone();
        Tokio::spawn_result(cx, async move {
            let rows: Vec<tokio_postgres::Row> = client
                .query(&sql as &str, &[])
                .await
                .context("Query execution failed")?;
            Ok(rows)
        })
    }

    pub fn fetch_schemas(&self, cx: &App) -> Task<anyhow::Result<Vec<SchemaInfo>>> {
        let client = self.client.clone();
        Tokio::spawn_result(cx, async move {
            let rows: Vec<tokio_postgres::Row> = client
                .query(
                    "SELECT schema_name FROM information_schema.schemata \
                     WHERE schema_name NOT IN ('information_schema', 'pg_catalog', 'pg_toast') \
                     ORDER BY schema_name",
                    &[],
                )
                .await
                .context("Failed to fetch schemas")?;

            let schemas = rows
                .iter()
                .map(|row: &tokio_postgres::Row| -> anyhow::Result<SchemaInfo> {
                    let name: String = row.try_get(0).context("Failed to read schema name")?;
                    Ok(SchemaInfo {
                        name,
                        tables: Vec::new(),
                    })
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            Ok(schemas)
        })
    }

    pub fn fetch_tables(
        &self,
        schema_name: &str,
        cx: &App,
    ) -> Task<anyhow::Result<Vec<TableInfo>>> {
        let client = self.client.clone();
        let schema_name = schema_name.to_string();
        Tokio::spawn_result(cx, async move {
            let rows: Vec<tokio_postgres::Row> = client
                .query(
                    "SELECT table_name FROM information_schema.tables \
                     WHERE table_schema = $1 \
                     ORDER BY table_name",
                    &[&schema_name],
                )
                .await
                .context("Failed to fetch tables")?;

            let tables = rows
                .iter()
                .map(|row: &tokio_postgres::Row| -> anyhow::Result<TableInfo> {
                    let name: String = row.try_get(0).context("Failed to read table name")?;
                    Ok(TableInfo {
                        name,
                        schema: schema_name.clone(),
                        columns: Vec::new(),
                    })
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            Ok(tables)
        })
    }

    pub fn fetch_columns(
        &self,
        schema_name: &str,
        table_name: &str,
        cx: &App,
    ) -> Task<anyhow::Result<Vec<ColumnInfo>>> {
        let client = self.client.clone();
        let schema_name = schema_name.to_string();
        let table_name = table_name.to_string();
        Tokio::spawn_result(cx, async move {
            let rows: Vec<tokio_postgres::Row> = client
                .query(
                    "SELECT column_name, data_type, is_nullable, column_default \
                     FROM information_schema.columns \
                     WHERE table_schema = $1 AND table_name = $2 \
                     ORDER BY ordinal_position",
                    &[&schema_name, &table_name],
                )
                .await
                .context("Failed to fetch columns")?;

            let columns = rows
                .iter()
                .map(|row: &tokio_postgres::Row| -> anyhow::Result<ColumnInfo> {
                    let name: String = row.try_get(0).context("Failed to read column name")?;
                    let data_type: String = row.try_get(1).context("Failed to read column data type")?;
                    let nullable: String = row.try_get(2).context("Failed to read column nullability")?;
                    let default: Option<String> = row.try_get(3).context("Failed to read column default")?;
                    Ok(ColumnInfo {
                        name,
                        data_type,
                        nullable: nullable == "YES",
                        default,
                    })
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            Ok(columns)
        })
    }
}

pub enum ConnectionManagerEvent {
    ConnectionStateChanged {
        #[allow(dead_code)]
        connection_name: String,
        #[allow(dead_code)]
        state: ConnectionState,
    },
    #[allow(dead_code)]
    SchemaUpdated(String),
}

pub struct ConnectionManager {
    connections: HashMap<String, PostgresConnection>,
}

impl EventEmitter<ConnectionManagerEvent> for ConnectionManager {}

impl ConnectionManager {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            connections: HashMap::default(),
        }
    }

    pub fn add_connection(
        &mut self,
        name: String,
        connection: PostgresConnection,
        cx: &mut Context<Self>,
    ) {
        log::info!("Database connection established: {}", name);
        self.connections.insert(name.clone(), connection);
        cx.emit(ConnectionManagerEvent::ConnectionStateChanged {
            connection_name: name,
            state: ConnectionState::Connected,
        });
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn remove_connection(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.connections.remove(name).is_some() {
            log::info!("Database connection removed: {}", name);
            cx.emit(ConnectionManagerEvent::ConnectionStateChanged {
                connection_name: name.to_string(),
                state: ConnectionState::Disconnected,
            });
            cx.notify();
        }
    }

    pub fn get_connection(&self, name: &str) -> Option<&PostgresConnection> {
        self.connections.get(name)
    }

    pub fn connection_names(&self) -> Vec<String> {
        self.connections.keys().cloned().collect()
    }

    pub fn is_connected(&self, name: &str) -> bool {
        self.connections
            .get(name)
            .map_or(false, |conn| conn.state == ConnectionState::Connected)
    }

    pub fn query(
        &self,
        connection_name: &str,
        sql: &str,
        cx: &App,
    ) -> anyhow::Result<Task<anyhow::Result<Vec<tokio_postgres::Row>>>> {
        let connection = self
            .connections
            .get(connection_name)
            .ok_or_else(|| anyhow!("Connection '{}' not found", connection_name))?;
        Ok(connection.query(sql, cx))
    }
}
