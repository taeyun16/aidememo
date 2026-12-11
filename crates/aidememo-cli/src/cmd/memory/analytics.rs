//! Analytics CLI commands backed by native SQLite 3.51 read-only SQL.

use aidememo_core::{AideMemo, AideMemoError, SqlQueryResult};
use bpaf::Bpaf;
use std::fmt::Write as _;

#[derive(Debug, Clone, Bpaf)]
pub enum AnalyticsCommand {
    /// Rebuild analytics engine from canonical store
    #[bpaf(command("rebuild"))]
    Rebuild,
    /// Show analytics engine statistics
    #[bpaf(command("stats"))]
    Stats,
    /// Query analytics with read-only SQL
    #[bpaf(command("query"))]
    Query {
        /// Maximum number of rows to return (default 200)
        #[bpaf(long, short, argument("N"))]
        limit: Option<usize>,
        /// Read-only SQL query to execute
        #[bpaf(positional("SQL"))]
        sql: String,
    },
    /// Run predefined analytical queries
    #[bpaf(command("report"))]
    Report {
        /// Optional limit for results (default 10)
        #[bpaf(long, short, argument("N"))]
        limit: Option<usize>,
        /// Report type: growth, sources, centrality, or timeline
        #[bpaf(positional("TYPE"))]
        report_type: String,
    },
}

pub fn run_analytics(
    cmd: AnalyticsCommand,
    wiki: &AideMemo,
    json: bool,
) -> Result<String, AideMemoError> {
    match cmd {
        AnalyticsCommand::Rebuild => {
            let stats = wiki.analytics_rebuild()?;
            format_analytics_stats(&stats, "Rebuilt analytics", "analytics rebuild", json)
        }
        AnalyticsCommand::Stats => {
            let stats = wiki.analytics_stats()?;
            format_analytics_stats(&stats, "Analytics Statistics", "analytics stats", json)
        }
        AnalyticsCommand::Query { limit, sql } => {
            let res = wiki.query_sql(&sql, limit.unwrap_or(200))?;
            if json {
                return serialize_query_result(&sql, &res);
            }
            Ok(format_query_table(&res))
        }
        AnalyticsCommand::Report { limit, report_type } => {
            run_report(&report_type, limit.unwrap_or(10), wiki, json)
        }
    }
}

fn run_report(
    report_type: &str,
    limit: usize,
    wiki: &AideMemo,
    json: bool,
) -> Result<String, AideMemoError> {
    let (heading, sql) = match report_type {
        "growth" => (
            "Fact Growth by Month:",
            format!(
                "SELECT strftime('%Y-%m', created_at / 1000.0, 'unixepoch') AS month, \
                 COUNT(*) AS fact_count \
                 FROM facts \
                 GROUP BY month \
                 ORDER BY month DESC \
                 LIMIT {limit}"
            ),
        ),
        "sources" => (
            "Top Sources by Current Facts:",
            format!(
                "SELECT COALESCE(source_id, '(no source)') AS source, \
                 COUNT(*) AS fact_count \
                 FROM facts \
                 WHERE superseded_at IS NULL \
                 GROUP BY source_id \
                 ORDER BY fact_count DESC \
                 LIMIT {limit}"
            ),
        ),
        "centrality" => (
            "Most Connected Entities:",
            format!(
                "SELECT e.name AS entity, \
                 COUNT(DISTINCT r.target_id) AS out_degree, \
                 COUNT(DISTINCT r2.source_id) AS in_degree, \
                 COUNT(DISTINCT r.target_id) + COUNT(DISTINCT r2.source_id) AS total_degree \
                 FROM entities e \
                 LEFT JOIN relations r ON e.id = r.source_id \
                 LEFT JOIN relations r2 ON e.id = r2.target_id \
                 GROUP BY e.id, e.name \
                 ORDER BY total_degree DESC \
                 LIMIT {limit}"
            ),
        ),
        "timeline" => (
            "Recent Facts Timeline (last 30 days):",
            format!(
                "SELECT date(created_at / 1000.0, 'unixepoch') AS day, \
                 fact_type, \
                 COUNT(*) AS count \
                 FROM facts \
                 WHERE created_at >= (CAST(strftime('%s', 'now', '-30 days') AS INTEGER) * 1000) \
                 GROUP BY day, fact_type \
                 ORDER BY day DESC, count DESC \
                 LIMIT {limit}"
            ),
        ),
        _ => {
            return Err(AideMemoError::InvalidInput(format!(
                "Unknown report type: {report_type}. Available: growth, sources, centrality, timeline"
            )));
        }
    };

    let res = wiki.query_sql(&sql, limit.max(1))?;
    if json {
        return serialize_query_result(&sql, &res);
    }
    Ok(format!("{heading}\n{}", format_query_table(&res)))
}

fn format_analytics_stats(
    stats: &aidememo_core::AnalyticsStats,
    label: &str,
    context: &str,
    json: bool,
) -> Result<String, AideMemoError> {
    if json {
        let payload = serde_json::json!({
            "engine": stats.engine,
            "entity_count": stats.entity_count,
            "fact_count": stats.fact_count,
            "current_fact_count": stats.current_fact_count,
            "relation_count": stats.relation_count,
            "total_size_bytes": stats.total_size_bytes,
        });
        return crate::to_pretty_json(&payload, context);
    }
    Ok(format!(
        "{label} ({}):\n  Entities: {}\n  Facts: {} ({} current)\n  Relations: {}\n  Size: {} bytes",
        stats.engine,
        stats.entity_count,
        stats.fact_count,
        stats.current_fact_count,
        stats.relation_count,
        stats.total_size_bytes
    ))
}

fn serialize_query_result(sql: &str, res: &SqlQueryResult) -> Result<String, AideMemoError> {
    let payload = serde_json::json!({
        "sql": sql,
        "columns": res.columns,
        "rows": res.rows,
        "row_count": res.row_count,
        "truncated": res.truncated,
    });
    crate::to_pretty_json(&payload, "analytics query")
}

fn format_cell(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::Null => "NULL".to_string(),
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn format_query_table(res: &SqlQueryResult) -> String {
    if res.rows.is_empty() {
        return "(no results)".to_string();
    }
    let mut out = String::new();
    if !res.columns.is_empty() {
        out.push_str(&res.columns.join("\t"));
        out.push('\n');
    }
    for row in &res.rows {
        let line: Vec<String> = row.iter().map(format_cell).collect();
        let _ = writeln!(out, "{}", line.join("\t"));
    }
    if res.truncated {
        let _ = writeln!(out, "... (truncated at {} rows)", res.row_count);
    }
    out.trim_end().to_string()
}
