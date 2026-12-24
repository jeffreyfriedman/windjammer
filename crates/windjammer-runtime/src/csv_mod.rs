//! CSV parsing and writing
//!
//! Windjammer's `std::csv` module maps to these functions.

/// Parse CSV string into rows
pub fn parse(data: &str) -> Result<Vec<Vec<String>>, String> {
    crate::csv_core::parse(data)
}

/// Parse CSV string into its header row and the rows under it
pub fn parse_with_headers(data: &str) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    crate::csv_core::parse_with_headers(data)
}

/// Write rows to CSV string
pub fn write(rows: &[Vec<String>]) -> Result<String, String> {
    crate::csv_core::write(rows)
}

/// Write a header row and the rows under it to CSV string
pub fn write_with_headers(headers: &[String], rows: &[Vec<String>]) -> Result<String, String> {
    crate::csv_core::write_with_headers(headers, rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse() {
        let csv = "a,b,c\n1,2,3\n4,5,6";
        let rows = parse(csv).unwrap();
        // CSV reader treats first row as data, not headers (unless configured)
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], vec!["a", "b", "c"]);
        assert_eq!(rows[1], vec!["1", "2", "3"]);
        assert_eq!(rows[2], vec!["4", "5", "6"]);
    }

    #[test]
    fn headers_are_the_first_row_and_nothing_else() {
        let row = |r: &[&str]| r.iter().map(|f| f.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_with_headers("label,value\na,1\nb,2\n"), Ok((row(&["label", "value"]), vec![row(&["a", "1"]), row(&["b", "2"])])));
        assert_eq!(parse_with_headers("label,value\n"), Ok((row(&["label", "value"]), vec![])));
        assert_eq!(parse_with_headers(""), Ok((vec![], vec![])));
        assert!(parse_with_headers("a,b\n1\n").is_err(), "a row of another length is an error");
        let text = write_with_headers(&row(&["label", "value"]), &[row(&["a, b", "1"])]).unwrap();
        assert_eq!(text, "label,value\n\"a, b\",1\n");
        assert_eq!(parse_with_headers(&text), Ok((row(&["label", "value"]), vec![row(&["a, b", "1"])])));
    }

    #[test]
    fn test_write() {
        let rows = vec![
            vec!["a".to_string(), "b".to_string()],
            vec!["1".to_string(), "2".to_string()],
        ];
        let csv = write(&rows).unwrap();
        assert!(csv.contains("a,b"));
        assert!(csv.contains("1,2"));
    }
}
