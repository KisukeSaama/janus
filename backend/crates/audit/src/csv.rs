//! The journal as a file (`AuditCsv.java`).
//!
//! Rows are separated by CRLF and quotes are doubled inside a quoted field (RFC 4180). A cell that
//! would open with an operator is prefixed with an apostrophe, so a spreadsheet reads it as text
//! rather than as a formula: paths and details come from the outside.

use janus_core::json::format_instant;

use crate::journal::AuditEventRow;

const SEPARATOR: &str = ",";
const NEWLINE: &str = "\r\n";
pub const HEADER: &str = "occurred_at,actor_type,actor_label,actor_id,action,outcome,provider_id,request_method,request_path,status_code,detail,correlation_id";

pub fn render(events: &[AuditEventRow]) -> String {
    let mut csv = String::from(HEADER);
    csv.push_str(NEWLINE);
    for e in events {
        let cells = [
            cell(Some(&format_instant(&e.occurred_at))),
            cell(Some(&e.actor_type)),
            cell(e.actor_label.as_deref()),
            cell(e.actor_id.as_deref()),
            cell(Some(&e.action)),
            cell(Some(&e.outcome)),
            cell(e.provider_id.map(|id| id.to_string()).as_deref()),
            cell(e.request_method.as_deref()),
            cell(e.request_path.as_deref()),
            cell(e.status_code.map(|s| s.to_string()).as_deref()),
            cell(e.detail.as_deref()),
            cell(Some(&e.correlation_id)),
        ];
        csv.push_str(&cells.join(SEPARATOR));
        csv.push_str(NEWLINE);
    }
    csv
}

/// One field: neutralised against a spreadsheet reading it as a formula, then quoted.
fn cell(value: Option<&str>) -> String {
    let Some(value) = value.filter(|v| !v.is_empty()) else { return String::new() };
    let text = if starts_formula(value) { format!("'{value}") } else { value.to_string() };
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn starts_formula(value: &str) -> bool {
    matches!(value.chars().next(), Some('=' | '+' | '-' | '@' | '\t' | '\r'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use uuid::Uuid;

    fn event(method: Option<&str>, path: Option<&str>) -> AuditEventRow {
        AuditEventRow {
            id: Uuid::new_v4(),
            occurred_at: Utc::now(),
            actor_type: "APPLICATION".into(),
            actor_id: None,
            actor_label: None,
            owner_id: Some(Uuid::new_v4()),
            action: "GATEWAY_REQUEST".into(),
            outcome: "SUCCESS".into(),
            provider_id: None,
            request_method: method.map(str::to_string),
            request_path: path.map(str::to_string),
            status_code: None,
            detail: None,
            correlation_id: "correlation".into(),
            duration_ms: None,
        }
    }

    #[test]
    fn names_every_column_on_the_first_line() {
        let csv = render(&[]);
        assert_eq!(csv.lines().collect::<Vec<_>>(), vec![HEADER]);
        assert_eq!(
            HEADER,
            "occurred_at,actor_type,actor_label,actor_id,action,outcome,provider_id,request_method,request_path,status_code,detail,correlation_id"
        );
    }

    #[test]
    fn writes_one_row_per_event() {
        let csv = render(&[event(Some("GET"), Some("/spotify/v1/me")), event(Some("POST"), Some("/spotify/v1/play"))]);
        assert_eq!(csv.lines().count(), 3);
        assert!(csv.contains("\"/spotify/v1/me\""));
        assert!(csv.contains("\"GATEWAY_REQUEST\",\"SUCCESS\""));
        assert!(csv.ends_with("\"correlation\"\r\n"));
    }

    #[test]
    fn quotes_what_would_otherwise_split_the_row() {
        let mut entry = event(Some("GET"), Some("/x"));
        entry.detail = Some("cached, then \"revalidated\"".into());
        assert!(render(&[entry]).contains("\"cached, then \"\"revalidated\"\"\""));
    }

    #[test]
    fn refuses_to_hand_a_spreadsheet_a_formula() {
        let mut entry = event(Some("GET"), Some("/x"));
        entry.detail = Some("=1+1".into());
        assert!(render(&[entry]).contains("\"'=1+1\""));
        for lead in ["+", "-", "@", "\t", "\r"] {
            let mut entry = event(Some("GET"), Some("/x"));
            entry.detail = Some(format!("{lead}x"));
            assert!(render(&[entry]).contains(&format!("\"'{lead}x\"")));
        }
    }

    #[test]
    fn leaves_an_absent_value_empty_rather_than_quoting_nothing() {
        let entry = event(None, None);
        assert!(render(&[entry]).contains(",,"));
    }
}
