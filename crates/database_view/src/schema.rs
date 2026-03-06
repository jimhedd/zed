use collections::HashSet;

#[derive(Debug, Clone)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    #[allow(dead_code)]
    pub nullable: bool,
    #[allow(dead_code)]
    pub default: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TableInfo {
    pub name: String,
    pub schema: String,
    pub columns: Vec<ColumnInfo>,
}

#[derive(Debug, Clone)]
pub struct SchemaInfo {
    pub name: String,
    pub tables: Vec<TableInfo>,
}

#[derive(Debug, Clone)]
pub struct DatabaseSchema {
    pub connection_name: String,
    pub schemas: Vec<SchemaInfo>,
}

#[derive(Debug, Clone)]
pub enum SchemaTreeEntry {
    Connection {
        name: String,
    },
    Schema {
        name: String,
        connection_name: String,
    },
    Table {
        name: String,
        schema_name: String,
        connection_name: String,
    },
    Column {
        name: String,
        data_type: String,
        nullable: bool,
        table_name: String,
        schema_name: String,
        connection_name: String,
    },
    NoTables {
        schema_name: String,
        connection_name: String,
    },
    Error {
        message: String,
        connection_name: String,
    },
}

impl SchemaTreeEntry {
    pub fn depth(&self) -> usize {
        match self {
            SchemaTreeEntry::Connection { .. } => 0,
            SchemaTreeEntry::Schema { .. } => 1,
            SchemaTreeEntry::Table { .. } | SchemaTreeEntry::NoTables { .. } => 2,
            SchemaTreeEntry::Column { .. } => 3,
            SchemaTreeEntry::Error { .. } => 1,
        }
    }

    pub fn is_expandable(&self) -> bool {
        matches!(
            self,
            SchemaTreeEntry::Connection { .. }
                | SchemaTreeEntry::Schema { .. }
                | SchemaTreeEntry::Table { .. }
        )
    }

    pub fn key(&self) -> String {
        match self {
            SchemaTreeEntry::Connection { name } => format!("conn:{}", name),
            SchemaTreeEntry::Schema {
                name,
                connection_name,
            } => format!("schema:{}:{}", connection_name, name),
            SchemaTreeEntry::Table {
                name,
                schema_name,
                connection_name,
            } => format!("table:{}:{}:{}", connection_name, schema_name, name),
            SchemaTreeEntry::Column {
                name,
                table_name,
                schema_name,
                connection_name,
                ..
            } => format!(
                "col:{}:{}:{}:{}",
                connection_name, schema_name, table_name, name
            ),
            SchemaTreeEntry::NoTables {
                schema_name,
                connection_name,
            } => format!("notables:{}:{}", connection_name, schema_name),
            SchemaTreeEntry::Error {
                connection_name, ..
            } => format!("error:{}", connection_name),
        }
    }

    pub fn label(&self) -> String {
        match self {
            SchemaTreeEntry::Connection { name } => name.clone(),
            SchemaTreeEntry::Schema { name, .. } => name.clone(),
            SchemaTreeEntry::Table { name, .. } => name.clone(),
            SchemaTreeEntry::Column {
                name,
                data_type,
                nullable,
                ..
            } => {
                let null_marker = if *nullable { "?" } else { "" };
                format!("{} ({}{})", name, data_type, null_marker)
            }
            SchemaTreeEntry::NoTables { .. } => "No tables".to_string(),
            SchemaTreeEntry::Error { message, .. } => message.clone(),
        }
    }
}

pub fn flatten_schema(
    database_schema: &DatabaseSchema,
    expanded_entries: &HashSet<String>,
) -> Vec<SchemaTreeEntry> {
    let mut entries = Vec::new();

    let connection_entry = SchemaTreeEntry::Connection {
        name: database_schema.connection_name.clone(),
    };
    let connection_key = connection_entry.key();
    entries.push(connection_entry);

    if !expanded_entries.contains(&connection_key) {
        return entries;
    }

    if database_schema.schemas.is_empty() {
        entries.push(SchemaTreeEntry::Error {
            message: "No schemas found".to_string(),
            connection_name: database_schema.connection_name.clone(),
        });
        return entries;
    }

    for schema in &database_schema.schemas {
        let schema_entry = SchemaTreeEntry::Schema {
            name: schema.name.clone(),
            connection_name: database_schema.connection_name.clone(),
        };
        let schema_key = schema_entry.key();
        entries.push(schema_entry);

        if !expanded_entries.contains(&schema_key) {
            continue;
        }

        if schema.tables.is_empty() {
            entries.push(SchemaTreeEntry::NoTables {
                schema_name: schema.name.clone(),
                connection_name: database_schema.connection_name.clone(),
            });
            continue;
        }

        for table in &schema.tables {
            let table_entry = SchemaTreeEntry::Table {
                name: table.name.clone(),
                schema_name: schema.name.clone(),
                connection_name: database_schema.connection_name.clone(),
            };
            let table_key = table_entry.key();
            entries.push(table_entry);

            if !expanded_entries.contains(&table_key) {
                continue;
            }

            for column in &table.columns {
                entries.push(SchemaTreeEntry::Column {
                    name: column.name.clone(),
                    data_type: column.data_type.clone(),
                    nullable: column.nullable,
                    table_name: table.name.clone(),
                    schema_name: schema.name.clone(),
                    connection_name: database_schema.connection_name.clone(),
                });
            }
        }
    }

    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_flatten_empty_schema() {
        let schema = DatabaseSchema {
            connection_name: "test".to_string(),
            schemas: vec![],
        };
        let mut expanded = HashSet::default();
        expanded.insert("conn:test".to_string());

        let entries = flatten_schema(&schema, &expanded);
        assert_eq!(entries.len(), 2);
        assert!(matches!(&entries[0], SchemaTreeEntry::Connection { name } if name == "test"));
        assert!(matches!(&entries[1], SchemaTreeEntry::Error { .. }));
    }

    #[test]
    fn test_flatten_collapsed_connection() {
        let schema = DatabaseSchema {
            connection_name: "test".to_string(),
            schemas: vec![SchemaInfo {
                name: "public".to_string(),
                tables: vec![],
            }],
        };
        let expanded = HashSet::default();

        let entries = flatten_schema(&schema, &expanded);
        assert_eq!(entries.len(), 1);
        assert!(matches!(&entries[0], SchemaTreeEntry::Connection { name } if name == "test"));
    }

    #[test]
    fn test_flatten_with_tables() {
        let schema = DatabaseSchema {
            connection_name: "test".to_string(),
            schemas: vec![SchemaInfo {
                name: "public".to_string(),
                tables: vec![TableInfo {
                    name: "users".to_string(),
                    schema: "public".to_string(),
                    columns: vec![ColumnInfo {
                        name: "id".to_string(),
                        data_type: "integer".to_string(),
                        nullable: false,
                        default: None,
                    }],
                }],
            }],
        };
        let mut expanded = HashSet::default();
        expanded.insert("conn:test".to_string());
        expanded.insert("schema:test:public".to_string());
        expanded.insert("table:test:public:users".to_string());

        let entries = flatten_schema(&schema, &expanded);
        assert_eq!(entries.len(), 4);
        assert!(matches!(&entries[0], SchemaTreeEntry::Connection { name } if name == "test"));
        assert!(matches!(&entries[1], SchemaTreeEntry::Schema { name, connection_name } if name == "public" && connection_name == "test"));
        assert!(matches!(&entries[2], SchemaTreeEntry::Table { name, schema_name, connection_name } if name == "users" && schema_name == "public" && connection_name == "test"));
        assert!(matches!(&entries[3], SchemaTreeEntry::Column { name, data_type, nullable, .. } if name == "id" && data_type == "integer" && !nullable));
    }

    #[test]
    fn test_flatten_no_tables_placeholder() {
        let schema = DatabaseSchema {
            connection_name: "test".to_string(),
            schemas: vec![SchemaInfo {
                name: "empty_schema".to_string(),
                tables: vec![],
            }],
        };
        let mut expanded = HashSet::default();
        expanded.insert("conn:test".to_string());
        expanded.insert("schema:test:empty_schema".to_string());

        let entries = flatten_schema(&schema, &expanded);
        assert_eq!(entries.len(), 3);
        assert!(matches!(&entries[2], SchemaTreeEntry::NoTables { .. }));
        assert_eq!(entries[2].label(), "No tables");
    }

    #[test]
    fn test_column_label_format() {
        let column = SchemaTreeEntry::Column {
            name: "email".to_string(),
            data_type: "varchar".to_string(),
            nullable: true,
            table_name: "users".to_string(),
            schema_name: "public".to_string(),
            connection_name: "test".to_string(),
        };
        assert_eq!(column.label(), "email (varchar?)");

        let non_null_column = SchemaTreeEntry::Column {
            name: "id".to_string(),
            data_type: "integer".to_string(),
            nullable: false,
            table_name: "users".to_string(),
            schema_name: "public".to_string(),
            connection_name: "test".to_string(),
        };
        assert_eq!(non_null_column.label(), "id (integer)");
    }

    #[test]
    fn test_entry_expandability() {
        assert!(SchemaTreeEntry::Connection {
            name: "test".to_string()
        }
        .is_expandable());
        assert!(SchemaTreeEntry::Schema {
            name: "public".to_string(),
            connection_name: "test".to_string()
        }
        .is_expandable());
        assert!(SchemaTreeEntry::Table {
            name: "users".to_string(),
            schema_name: "public".to_string(),
            connection_name: "test".to_string()
        }
        .is_expandable());
        assert!(!SchemaTreeEntry::Column {
            name: "id".to_string(),
            data_type: "integer".to_string(),
            nullable: false,
            table_name: "users".to_string(),
            schema_name: "public".to_string(),
            connection_name: "test".to_string()
        }
        .is_expandable());
    }
}
