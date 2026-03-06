use std::fmt::Write;
use tokio_postgres::types::Type;

#[derive(Debug, Clone)]
pub struct ColumnHeader {
    pub name: String,
    #[allow(dead_code)]
    pub data_type: String,
}

#[derive(Debug, Clone)]
pub struct QueryResults {
    pub columns: Vec<ColumnHeader>,
    pub rows: Vec<Vec<String>>,
    pub row_count: usize,
    pub execution_time_ms: u128,
    pub truncated: bool,
    pub error: Option<String>,
}

impl QueryResults {
    #[allow(dead_code)]
    pub fn empty() -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            row_count: 0,
            execution_time_ms: 0,
            truncated: false,
            error: None,
        }
    }

    pub fn from_error(error: String, execution_time_ms: u128) -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            row_count: 0,
            execution_time_ms,
            truncated: false,
            error: Some(error),
        }
    }

    pub fn from_rows(
        pg_rows: &[tokio_postgres::Row],
        max_rows: usize,
        execution_time_ms: u128,
    ) -> Self {
        if pg_rows.is_empty() {
            return Self {
                columns: Vec::new(),
                rows: Vec::new(),
                row_count: 0,
                execution_time_ms,
                truncated: false,
                error: None,
            };
        }

        let columns: Vec<ColumnHeader> = pg_rows
            .first()
            .map(|row| {
                row.columns()
                    .iter()
                    .map(|col| ColumnHeader {
                        name: col.name().to_string(),
                        data_type: col.type_().name().to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let total_rows = pg_rows.len();
        let truncated = total_rows > max_rows;
        let rows_to_process = if truncated { max_rows } else { total_rows };

        let rows: Vec<Vec<String>> = pg_rows
            .iter()
            .take(rows_to_process)
            .map(|row| {
                (0..row.columns().len())
                    .map(|col_index| row_value_to_string(row, col_index))
                    .collect()
            })
            .collect();

        Self {
            columns,
            rows,
            row_count: total_rows,
            execution_time_ms,
            truncated,
            error: None,
        }
    }

    pub fn status_text(&self) -> String {
        if let Some(error) = &self.error {
            return format!("Error: {}", error);
        }

        let mut status = format!(
            "{} row{} in {}ms",
            self.row_count,
            if self.row_count == 1 { "" } else { "s" },
            self.execution_time_ms,
        );

        if self.truncated {
            write!(
                &mut status,
                " (showing {} of {})",
                self.rows.len(),
                self.row_count
            )
            .ok();
        }

        status
    }
}

fn row_value_to_string(row: &tokio_postgres::Row, col_index: usize) -> String {
    let column = row.columns().get(col_index);
    let Some(column) = column else {
        return "NULL".to_string();
    };

    let column_type = column.type_();

    match *column_type {
        Type::BOOL => try_get_display::<bool>(row, col_index),
        Type::INT2 => try_get_display::<i16>(row, col_index),
        Type::INT4 => try_get_display::<i32>(row, col_index),
        Type::INT8 => try_get_display::<i64>(row, col_index),
        Type::FLOAT4 => try_get_display::<f32>(row, col_index),
        Type::FLOAT8 => try_get_display::<f64>(row, col_index),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => {
            match row.try_get::<_, Option<String>>(col_index) {
                Ok(Some(value)) => value,
                Ok(None) => "NULL".to_string(),
                Err(_) => format_fallback(row, col_index),
            }
        }
        Type::BYTEA => match row.try_get::<_, Option<Vec<u8>>>(col_index) {
            Ok(Some(_)) => "<binary>".to_string(),
            Ok(None) => "NULL".to_string(),
            Err(_) => format_fallback(row, col_index),
        },
        Type::JSON | Type::JSONB => match row.try_get::<_, Option<serde_json::Value>>(col_index) {
            Ok(Some(value)) => serde_json::to_string(&value).unwrap_or_else(|_| format!("{:?}", value)),
            Ok(None) => "NULL".to_string(),
            Err(_) => format_fallback(row, col_index),
        },
        Type::BOOL_ARRAY => format_array::<bool>(row, col_index),
        Type::INT4_ARRAY => format_array::<i32>(row, col_index),
        Type::INT8_ARRAY => format_array::<i64>(row, col_index),
        Type::TEXT_ARRAY | Type::VARCHAR_ARRAY => format_array::<String>(row, col_index),
        Type::FLOAT4_ARRAY => format_array::<f32>(row, col_index),
        Type::FLOAT8_ARRAY => format_array::<f64>(row, col_index),
        _ => {
            // For unknown types, try to get as string first, then fallback
            match row.try_get::<_, Option<String>>(col_index) {
                Ok(Some(value)) => value,
                Ok(None) => "NULL".to_string(),
                Err(_) => format_fallback(row, col_index),
            }
        }
    }
}

fn try_get_display<T: std::fmt::Display + for<'a> tokio_postgres::types::FromSql<'a>>(
    row: &tokio_postgres::Row,
    col_index: usize,
) -> String {
    match row.try_get::<_, Option<T>>(col_index) {
        Ok(Some(value)) => value.to_string(),
        Ok(None) => "NULL".to_string(),
        Err(_) => format_fallback(row, col_index),
    }
}

fn format_array<T: std::fmt::Display + for<'a> tokio_postgres::types::FromSql<'a>>(
    row: &tokio_postgres::Row,
    col_index: usize,
) -> String {
    match row.try_get::<_, Option<Vec<T>>>(col_index) {
        Ok(Some(values)) => values
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(", "),
        Ok(None) => "NULL".to_string(),
        Err(_) => format_fallback(row, col_index),
    }
}

fn format_fallback(_row: &tokio_postgres::Row, _col_index: usize) -> String {
    "<unsupported type>".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_results() {
        let results = QueryResults::empty();
        assert_eq!(results.row_count, 0);
        assert!(!results.truncated);
        assert!(results.error.is_none());
    }

    #[test]
    fn test_error_results() {
        let results = QueryResults::from_error("connection lost".to_string(), 42);
        assert_eq!(results.execution_time_ms, 42);
        assert_eq!(results.error, Some("connection lost".to_string()));
        assert_eq!(results.status_text(), "Error: connection lost");
    }

    #[test]
    fn test_status_text_single_row() {
        let results = QueryResults {
            columns: vec![],
            rows: vec![vec!["test".to_string()]],
            row_count: 1,
            execution_time_ms: 5,
            truncated: false,
            error: None,
        };
        assert_eq!(results.status_text(), "1 row in 5ms");
    }

    #[test]
    fn test_status_text_multiple_rows() {
        let results = QueryResults {
            columns: vec![],
            rows: vec![vec!["a".to_string()], vec!["b".to_string()]],
            row_count: 2,
            execution_time_ms: 100,
            truncated: false,
            error: None,
        };
        assert_eq!(results.status_text(), "2 rows in 100ms");
    }

    #[test]
    fn test_status_text_truncated() {
        let results = QueryResults {
            columns: vec![],
            rows: vec![vec!["a".to_string()]],
            row_count: 50000,
            execution_time_ms: 200,
            truncated: true,
            error: None,
        };
        assert!(results.status_text().contains("showing 1 of 50000"));
    }
}
