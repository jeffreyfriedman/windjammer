//! `std::csv`: the one implementation both engines run.
//!
//! The compiled runtime (`csv_mod`) calls these functions; the interpreter includes this file (`#[path]`) and converts
//! its values around the same calls (`src/interpreter/builtins/std_data.rs`). So the row rules and the error texts
//! cannot differ between `wj run` and `wj build`.

/// Every row of `data`, the first one included: `parse` gives no row a special meaning.
pub fn parse(data: &str) -> Result<Vec<Vec<String>>, String> {
    let mut reader = csv::ReaderBuilder::new().has_headers(false).from_reader(data.as_bytes());
    reader.records().map(|r| r.map(|r| r.iter().map(str::to_string).collect()).map_err(|e| e.to_string())).collect()
}

/// The first row of `data` apart from the rows under it; both are empty when `data` has no row.
pub fn parse_with_headers(data: &str) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    let mut rows = parse(data)?.into_iter();
    Ok((rows.next().unwrap_or_default(), rows.collect()))
}

/// `rows` as CSV text. Every row must be as long as the first (`Err` otherwise).
pub fn write(rows: &[Vec<String>]) -> Result<String, String> {
    text_of(rows.iter().map(Vec::as_slice))
}

/// `headers`, then `rows`, as CSV text. Every row must be as long as `headers` (`Err` otherwise).
pub fn write_with_headers(headers: &[String], rows: &[Vec<String>]) -> Result<String, String> {
    text_of(std::iter::once(headers).chain(rows.iter().map(Vec::as_slice)))
}

fn text_of<'a>(rows: impl Iterator<Item = &'a [String]>) -> Result<String, String> {
    let mut writer = csv::Writer::from_writer(Vec::new());
    for row in rows {
        writer.write_record(row).map_err(|e| e.to_string())?;
    }
    String::from_utf8(writer.into_inner().map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}
