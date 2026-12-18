//! Project Google responses for an explicitly authorized runtime connection.
//! Never expose token sources, HTTP errors, signed media URLs or message parts.
use super::{Google, Page, Value, invalid, io, json, opaque, resource};
use base64::{
    Engine,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Capture a single operator-supplied credential in memory for the life of
/// the grant. Never look up a newly selected account during a request.
pub struct Binding {
    token: super::HeaderValue,
}
impl Binding {
    pub fn capture(token: &str) -> io::Result<Self> {
        if token.is_empty() || !token.is_ascii() {
            return Err(invalid("Expected a Google access token"));
        }
        Ok(Self {
            token: Google::new(token)?.token,
        })
    }
    pub fn request(&self, read: impl FnOnce(&Google) -> io::Result<Value>) -> io::Result<Value> {
        let api = Google {
            client: crate::api::client()?,
            token: self.token.clone(),
            #[cfg(test)]
            test_origin: None,
        };
        self.checked(&api, read)
    }
    fn checked(
        &self,
        api: &Google,
        read: impl FnOnce(&Google) -> io::Result<Value>,
    ) -> io::Result<Value> {
        if api.token != self.token {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let secret = api
            .token
            .to_str()
            .ok()
            .and_then(|s| s.strip_prefix("Bearer "))
            .filter(|s| !s.is_empty())
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let value = read(api)?;
        if contains(&value, secret) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if serde_json::to_vec(&value)?.len() > 3 * 1024 * 1024 {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        Ok(value)
    }
}
fn contains(v: &Value, secret: &str) -> bool {
    match v {
        Value::String(text) => text.contains(secret),
        Value::Array(rows) => rows.iter().any(|row| contains(row, secret)),
        Value::Object(fields) => fields
            .iter()
            .any(|(k, value)| k.contains(secret) || contains(value, secret)),
        _ => false,
    }
}
fn fields(row: &Value, keys: &[&str]) -> Value {
    let mut result = json!({});
    for key in keys {
        if let Some(v) = row
            .get(key)
            .filter(|v| v.is_string() || v.is_number() || v.is_boolean())
        {
            result[*key] = v.clone();
        }
    }
    result
}
fn id(row: &Value) -> io::Result<&str> {
    opaque(row["id"].as_str().unwrap_or(""), 1024)
}
fn page(
    reply: &Value,
    field: &str,
    limit: u32,
    project: impl Fn(&Value) -> io::Result<Value>,
) -> io::Result<Value> {
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(input) = reply.get(field) {
        let input = input
            .as_array()
            .filter(|a| a.len() <= limit as usize)
            .ok_or_else(|| invalid("Invalid Google page"))?;
        for row in input {
            if !seen.insert(id(row)?) {
                return Err(invalid("Duplicate Google resource"));
            }
            rows.push(project(row)?);
        }
    } else if !reply.is_object() {
        return Err(invalid("Missing Google result"));
    }
    let next = reply
        .get("nextPageToken")
        .filter(|v| !v.is_null())
        .map(|v| opaque(v.as_str().unwrap_or(""), 2048))
        .transpose()?;
    Ok(json!({"items":rows,"next":next,"incomplete":reply["incompleteSearch"]==true}))
}
fn event(row: &Value) -> Value {
    let mut output = fields(
        row,
        &["id", "summary", "status", "updated", "etag", "transparency"],
    );
    for edge in ["start", "end"] {
        output[edge] = fields(&row[edge], &["date", "dateTime", "timeZone"]);
    }
    output
}
fn plain_parts(part: &Value, depth: u8, body: &mut String) -> io::Result<()> {
    if depth > 20 {
        return Err(invalid("Too many nested Gmail parts"));
    }
    if part["headers"].as_array().is_some_and(|headers| {
        headers.iter().any(|header| {
            header["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case("Content-Disposition"))
                && header["value"].as_str().is_none_or(|v| {
                    !v.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("inline")
                })
        })
    }) || part.get("filename").is_some_and(|v| v.as_str() != Some(""))
        || part["body"]["attachmentId"].is_string()
    {
        return Ok(());
    }
    if part["mimeType"]
        .as_str()
        .is_some_and(|t| t.eq_ignore_ascii_case("text/plain"))
        && let Some(data) = part["body"]["data"].as_str()
    {
        if data.len() > 1024 * 1024 {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(data)
            .or_else(|_| URL_SAFE.decode(data))
            .map_err(|_| invalid("Invalid Gmail text encoding"))?;
        let decoded =
            std::str::from_utf8(&bytes).map_err(|_| invalid("Choose a UTF-8 mail body"))?;
        if body.len() + decoded.len() + 1 > 512 * 1024 {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(decoded);
    }
    if part["mimeType"]
        .as_str()
        .is_some_and(|m| m.to_ascii_lowercase().starts_with("multipart/"))
        && let Some(parts) = part["parts"].as_array()
    {
        for child in parts {
            plain_parts(child, depth + 1, body)?;
        }
    }
    Ok(())
}
fn doc_text(elements: &Value, depth: u8, out: &mut String) -> io::Result<()> {
    if depth > 12 {
        return Err(invalid("Too many nested document tables"));
    }
    let parts = elements
        .as_array()
        .ok_or_else(|| invalid("Missing Google document body"))?;
    for item in parts {
        if let Some(runs) = item["paragraph"]["elements"].as_array() {
            for run in runs {
                if let Some(text) = run["textRun"]["content"].as_str() {
                    if out.len() + text.len() > 1024 * 1024 {
                        return Err(io::ErrorKind::FileTooLarge.into());
                    }
                    out.push_str(text);
                }
            }
        }
        if let Some(rows) = item["table"]["tableRows"].as_array() {
            for cell in rows
                .iter()
                .filter_map(|r| r["tableCells"].as_array())
                .flatten()
            {
                doc_text(&cell["content"], depth + 1, out)?;
            }
        }
    }
    Ok(())
}
impl Google {
    pub fn paired_calendars(&self, p: Page<'_>) -> io::Result<Value> {
        let limit = p.limit;
        page(&self.calendars(p)?, "items", limit, |v| {
            Ok(fields(
                v,
                &["id", "summary", "primary", "timeZone", "accessRole"],
            ))
        })
    }
    pub fn paired_events(
        &self,
        cal: &str,
        from: Option<&str>,
        to: Option<&str>,
        p: Page<'_>,
    ) -> io::Result<Value> {
        let limit = p.limit;
        page(&self.events(cal, from, to, p)?, "items", limit, |v| {
            Ok(event(v))
        })
    }
    pub fn paired_event(&self, cal: &str, id: &str) -> io::Result<Value> {
        Ok(event(&self.event(cal, id)?))
    }
    pub fn paired_message(&self, key: &str, full: bool) -> io::Result<Value> {
        let data = self.gmail_get(key, full)?;
        let mut result = fields(&data, &["id", "threadId", "internalDate"]);
        let mut headers = Vec::new();
        if let Some(rows) = data["payload"]["headers"].as_array() {
            for row in rows {
                if row["name"].as_str().is_some_and(|n| {
                    ["From", "To", "Date", "Subject"]
                        .iter()
                        .any(|allowed| n.eq_ignore_ascii_case(allowed))
                }) {
                    headers.push(fields(row, &["name", "value"]));
                }
            }
        }
        result["headers"] = json!(headers);
        if full {
            let mut text = String::new();
            plain_parts(&data["payload"], 0, &mut text)?;
            result["text"] = text.into();
        }
        Ok(result)
    }
    pub fn paired_mail_search(&self, query: &str, p: Page<'_>) -> io::Result<Value> {
        let limit = p.limit;
        page(&self.gmail_list(Some(query), p)?, "messages", limit, |v| {
            Ok(fields(v, &["id", "threadId"]))
        })
    }
    pub fn paired_drive(
        &self,
        folder: &str,
        query: Option<&str>,
        p: Page<'_>,
    ) -> io::Result<Value> {
        let limit = p.limit;
        if folder == "root" {
            return Err(invalid("Select an explicit Drive folder ID"));
        }
        page(
            &self.drive_list(Some(folder), query, p)?,
            "files",
            limit,
            |v| {
                if !v["parents"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v == folder))
                {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                Ok(fields(
                    v,
                    &["id", "name", "size", "mimeType", "modifiedTime"],
                ))
            },
        )
    }
    pub fn paired_file(&self, id: &str) -> io::Result<Value> {
        resource(id)?;
        let v = self.drive_file(id)?;
        Ok(fields(
            &v,
            &["id", "name", "size", "mimeType", "modifiedTime"],
        ))
    }
    pub fn paired_document(&self, id: &str) -> io::Result<Value> {
        let v = self.document(id)?;
        let mut text = String::new();
        doc_text(&v["body"]["content"], 0, &mut text)?;
        let mut result = fields(&v, &["documentId", "revisionId", "title"]);
        result["text"] = text.into();
        Ok(result)
    }
    pub fn paired_contacts(&self, query: &str) -> io::Result<Value> {
        let v = self.find_contacts(query)?;
        let mut items = Vec::new();
        if let Some(rows) = v["results"].as_array() {
            if rows.len() > 30 {
                return Err(invalid("Too many contacts"));
            }
            for entry in rows {
                let mut row = json!({});
                for (kind, field) in [
                    ("names", "displayName"),
                    ("emailAddresses", "value"),
                    ("phoneNumbers", "value"),
                ] {
                    if let Some(values) = entry["person"][kind].as_array() {
                        row[kind] = json!(
                            values
                                .iter()
                                .filter_map(|v| v[field].as_str())
                                .collect::<Vec<_>>()
                        );
                    }
                }
                items.push(row);
            }
        }
        Ok(json!({"items":items}))
    }
}

// Require a full, finite A1 rectangle for sharing. Named ranges, whole
// columns and unqualified tabs can silently expand when a sheet changes.
#[derive(PartialEq, Eq, Debug)]
struct Area {
    tab: String,
    col: usize,
    row: usize,
    width: usize,
    height: usize,
}
fn area(a1: &str) -> io::Result<Area> {
    let bad = || invalid("Select an explicit A1 rectangle such as Data!A1:C10");
    let (title, cells) = opaque(a1, 1024)?.rsplit_once('!').ok_or_else(bad)?;
    let title = if let Some(s) = title.strip_prefix('\'') {
        let value = s.strip_suffix('\'').ok_or_else(bad)?;
        let unquoted = value.replace("''", "'");
        if unquoted.replace('\'', "''") != value {
            return Err(bad());
        }
        unquoted
    } else {
        if title.contains(['\'', '!']) {
            return Err(bad());
        }
        title.to_owned()
    };
    if title.trim().is_empty() {
        return Err(bad());
    }
    let point = |cell: &str| -> io::Result<(usize, usize)> {
        let cell = cell.strip_prefix('$').unwrap_or(cell);
        let n = cell.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
        if !(1..=3).contains(&n) {
            return Err(bad());
        }
        let col = cell[..n].bytes().fold(0usize, |a, c| {
            a * 26 + usize::from(c.to_ascii_uppercase() - b'A' + 1)
        });
        let row = cell[n..].strip_prefix('$').unwrap_or(&cell[n..]);
        if row.starts_with('0') || !row.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        let row = row
            .parse::<usize>()
            .ok()
            .filter(|n| *n <= 10_000_000)
            .ok_or_else(bad)?;
        Ok((col, row))
    };
    let (start, end) = cells.split_once(':').unwrap_or((cells, cells));
    let (col, row) = point(start)?;
    let (last, bottom) = point(end)?;
    let width = last.checked_sub(col).ok_or_else(bad)? + 1;
    let height = bottom.checked_sub(row).ok_or_else(bad)? + 1;
    if width.checked_mul(height).is_none_or(|v| v > 20_000) {
        return Err(bad());
    }
    Ok(Area {
        tab: title,
        col,
        row,
        width,
        height,
    })
}
pub fn check_id(id: &str) -> io::Result<()> {
    resource(id).map(drop)
}
pub fn check_calendar(name: &str) -> io::Result<()> {
    super::calendar::calendar(name).map(drop)
}
pub fn check_range(a1: &str) -> io::Result<()> {
    area(a1).map(drop)
}
fn validate_rows(values: &Value, target: &Area) -> io::Result<()> {
    if values.as_array().is_none_or(|rows| {
        rows.len() > target.height
            || rows.iter().any(|row| {
                row.as_array().is_none_or(|cells| {
                    cells.len() > target.width
                        || cells
                            .iter()
                            .any(|v| !v.is_boolean() && !v.is_string() && !v.is_number())
                })
            })
    }) {
        return Err(invalid("Values exceed the selected cell rectangle"));
    }
    Ok(())
}
impl Google {
    pub fn paired_cells(&self, id: &str, a1: &str) -> io::Result<Value> {
        let expected = area(a1)?;
        let data = self.sheet_values(id, a1)?;
        let observed = area(
            data["range"]
                .as_str()
                .ok_or_else(|| invalid("Missing sheet range"))?,
        )?;
        if observed != expected {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let values = data.get("values").cloned().unwrap_or(json!([]));
        validate_rows(&values, &expected)?;
        let revision = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(id, a1, &values))?)
        );
        Ok(json!({"spreadsheetId":id,"range":a1,"values":values,"revision":revision}))
    }
    pub fn update_paired_cells(
        &self,
        id: &str,
        a1: &str,
        revision: &str,
        values: &Value,
    ) -> io::Result<Value> {
        validate_rows(values, &area(a1)?)?;
        if self.paired_cells(id, a1)?["revision"] != revision {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let confirmed = self.write_sheet(id, a1, values, false)?;
        Ok(fields(
            &confirmed,
            &[
                "spreadsheetId",
                "updatedRange",
                "updatedCells",
                "updatedRows",
                "updatedColumns",
            ],
        ))
    }
    pub fn paired_calendar_add(
        &self,
        calendar: &str,
        key: uuid::Uuid,
        title: &str,
        start: &str,
        end: &str,
    ) -> io::Result<Value> {
        if key.is_nil() {
            return Err(invalid("Use a new event UUID"));
        }
        Ok(event(&self.create_event(
            calendar,
            Some(&key.simple().to_string()),
            title,
            start,
            end,
        )?))
    }
    pub fn paired_calendar_edit(
        &self,
        cal: &str,
        id: &str,
        etag: &str,
        title: &str,
    ) -> io::Result<Value> {
        Ok(event(&self.rename_event(cal, id, etag, title)?))
    }
    pub fn paired_doc_edit(
        &self,
        id: &str,
        revision: &str,
        text: &str,
        find: Option<&str>,
    ) -> io::Result<Value> {
        let result = self.edit_document(id, revision, text, find)?;
        Ok(json!({"documentId":id,
            "revisionId":result["writeControl"]["requiredRevisionId"].as_str(),
            "replacements":result["replies"][0]["replaceAllText"]["occurrencesChanged"].as_u64()}))
    }
}
