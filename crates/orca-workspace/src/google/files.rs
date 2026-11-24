use super::*;
const FILE_FIELDS: &str = "id,name,mimeType,parents,modifiedTime,size,webViewLink";
const FOLDER: &str = "application/vnd.google-apps.folder";

fn range(s: &str) -> io::Result<&str> {
    opaque(s, 1024)?;
    if s.trim().is_empty() || matches!(s, "." | "..") {
        Err(invalid("Supply a Sheets A1 range"))
    } else {
        Ok(s)
    }
}
fn supported_number(v: &Value) -> bool {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    v.as_f64()
        .is_some_and(|n| n.is_finite() && (n.fract() != 0.0 || n.abs() <= MAX_SAFE_INTEGER))
}
fn rows(v: &Value) -> io::Result<&[Value]> {
    let rows = v
        .as_array()
        .filter(|r| !r.is_empty() && r.len() <= 20_000)
        .ok_or_else(|| invalid("Supply a JSON array of nonempty cell rows"))?;
    let mut count = 0;
    for row in rows {
        let cells = row
            .as_array()
            .filter(|r| !r.is_empty() && r.len() <= 1000)
            .ok_or_else(|| invalid("Supply 1 to 1000 cells per sheet row"))?;
        count += cells.len();
        if count > 20_000
            || !cells.iter().all(|c| {
                supported_number(c)
                    || c.is_boolean()
                    || c.as_str().is_some_and(|s| s.len() <= 50_000)
            })
        {
            return Err(invalid(
                "Use up to 20000 text, numeric or boolean cells, with at most 50000 bytes per string. Supply integers beyond the exact Sheets numeric range as strings.",
            ));
        }
    }
    Ok(rows)
}
fn confirmed_cells(expected: &[Value], returned: &Value) -> bool {
    let actual = returned.as_array();
    expected.iter().enumerate().all(|(i, row)| {
        row.as_array().unwrap().iter().enumerate().all(|(j, want)| {
            let got = actual
                .and_then(|rows| rows.get(i))
                .and_then(Value::as_array)
                .and_then(|cells| cells.get(j));
            got == Some(want)
                || want == "" && got.is_none()
                || want.is_number()
                    && got.is_some_and(|v| v.is_number() && v.as_f64() == want.as_f64())
        })
    })
}
fn range_start(s: &str) -> Option<(&str, &str)> {
    let (tab, cells) = s.rsplit_once('!')?;
    let start = cells.split(':').next()?;
    (!tab.is_empty() && !start.is_empty()).then_some((tab, start))
}
fn requested_start_matches(requested: &str, updated: (&str, &str), append: bool) -> bool {
    let Some((tab, cell)) = range_start(requested) else {
        return true;
    };
    let title = |s: &str| {
        s.strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .unwrap_or(s)
            .replace("''", "'")
    };
    if title(tab) != title(updated.0) {
        return false;
    }
    // A table append can land below the supplied range. Whole columns and rows have no exact starting cell.
    let cell = cell.replace('$', "");
    let has_coordinate = cell.starts_with(|c: char| c.is_ascii_alphabetic())
        && cell.ends_with(|c: char| c.is_ascii_digit());
    append || !has_coordinate || cell.eq_ignore_ascii_case(updated.1)
}
impl Google {
    fn drive_id(&self, id: &str) -> io::Result<String> {
        if id == "root" {
            let file = self.drive_file(id)?;
            return Ok(resource(file["id"].as_str().unwrap_or(""))?.to_owned());
        }
        Ok(resource(id)?.to_owned())
    }
    pub fn drive_list(
        &self,
        folder: Option<&str>,
        query: Option<&str>,
        page: Page<'_>,
    ) -> io::Result<Value> {
        let mut q = "trashed = false".to_string();
        if let Some(folder) = folder {
            q.push_str(&format!(" and '{}' in parents", self.drive_id(folder)?));
        }
        if let Some(term) = query {
            let term = opaque(term, 500)?
                .replace('\\', "\\\\")
                .replace('\'', "\\'");
            q.push_str(&format!(" and name contains '{term}'"));
        }
        let mut params = page.params("pageSize")?;
        params.extend([
            ("q".into(), q),
            (
                "fields".into(),
                format!("nextPageToken,incompleteSearch,files({FILE_FIELDS})"),
            ),
            ("spaces".into(), "drive".into()),
            ("orderBy".into(), "modifiedTime desc".into()),
        ]);
        self.get(Service::Drive, &["files"], &params)
    }
    pub fn drive_file(&self, id: &str) -> io::Result<Value> {
        let r = self.get(
            Service::Drive,
            &["files", resource(id)?],
            &[("fields".into(), FILE_FIELDS.into())],
        )?;
        if id == "root" {
            resource(r["id"].as_str().unwrap_or(""))?;
            if r["mimeType"] != FOLDER {
                return Err(invalid("Drive root did not resolve to a folder"));
            }
        } else if r["id"] != id {
            return Err(invalid("Drive returned a different file"));
        }
        Ok(r)
    }
    pub fn create_folder(&self, name: &str, parent: Option<&str>) -> io::Result<Value> {
        validate_title(name)?;
        let parent = parent.map(|id| self.drive_id(id)).transpose()?;
        let ids = self.get(
            Service::Drive,
            &["files", "generateIds"],
            &[
                ("count".into(), "1".into()),
                ("space".into(), "drive".into()),
                ("type".into(), "files".into()),
            ],
        )?;
        let id = resource(
            ids["ids"]
                .as_array()
                .filter(|r| r.len() == 1)
                .and_then(|r| r[0].as_str())
                .unwrap_or(""),
        )?;
        let mut body = json!({"id":id,"name":name,"mimeType":FOLDER});
        if let Some(parent) = &parent {
            body["parents"] = json!([parent]);
        }
        let matches = |v: &Value| {
            v["id"] == id
                && v["name"] == name
                && v["mimeType"] == FOLDER
                && parent.as_deref().is_none_or(|p| {
                    v["parents"]
                        .as_array()
                        .is_some_and(|r| r.len() == 1 && r[0] == p)
                })
        };
        let r = self.write(
            Service::Drive,
            Method::POST,
            &["files"],
            &[("fields".into(), FILE_FIELDS.into())],
            body,
            None,
        );
        match r {
            Ok(v) if matches(&v) => return Ok(v),
            Err(e)
                if !matches!(
                    e.kind(),
                    io::ErrorKind::Other | io::ErrorKind::AlreadyExists
                ) =>
            {
                return Err(e);
            }
            _ => {}
        }
        if let Ok(v) = self.drive_file(id)
            && matches(&v)
        {
            return Ok(v);
        }
        Err(uncertain(
            Service::Drive,
            format!("folder {id} could not be confirmed"),
        ))
    }
    pub fn document(&self, id: &str) -> io::Result<Value> {
        let r = self.get(Service::Docs, &["documents", resource(id)?], &[])?;
        if r["documentId"] != id {
            return Err(invalid("Docs returned a different document"));
        }
        Ok(r)
    }
    pub fn create_document(&self, title: &str) -> io::Result<Value> {
        let r = self.write(
            Service::Docs,
            Method::POST,
            &["documents"],
            &[],
            json!({"title":validate_title(title)?}),
            None,
        )?;
        if r["documentId"].as_str().is_none_or(str::is_empty) || r["title"] != title {
            return Err(uncertain(
                Service::Docs,
                "missing created document or unexpected title",
            ));
        }
        Ok(r)
    }
    pub fn edit_document(
        &self,
        id: &str,
        revision: &str,
        value: &str,
        find: Option<&str>,
    ) -> io::Result<Value> {
        let revision = opaque(revision, 512)?;
        let operation = if let Some(find) = find {
            if value.len() > 262_144 || value.contains('\0') {
                return Err(invalid("Replacement exceeds 256 KiB or contains NUL"));
            }
            json!({"replaceAllText":{"containsText":{"text":text(find)?,"matchCase":true},"replaceText":value}})
        } else {
            json!({"insertText":{"endOfSegmentLocation":{},"text":text(value)?}})
        };
        let path = format!("{}:batchUpdate", resource(id)?);
        let r = self.write(
            Service::Docs,
            Method::POST,
            &["documents", &path],
            &[],
            json!({"writeControl":{"requiredRevisionId":revision},"requests":[operation]}),
            None,
        )?;
        if r["documentId"] != id || r["replies"].as_array().is_none_or(|a| a.len() != 1) {
            return Err(uncertain(
                Service::Docs,
                "missing document batch confirmation",
            ));
        }
        Ok(r)
    }
    pub fn spreadsheet(&self, id: &str) -> io::Result<Value> {
        let fields = "spreadsheetId,spreadsheetUrl,properties(title),sheets(properties(sheetId,title,gridProperties))";
        let r = self.get(
            Service::Sheets,
            &["spreadsheets", resource(id)?],
            &[("fields".into(), fields.into())],
        )?;
        if r["spreadsheetId"] != id {
            return Err(invalid("Sheets returned a different spreadsheet"));
        }
        Ok(r)
    }
    pub fn create_sheet(&self, title: &str) -> io::Result<Value> {
        let r = self.write(
            Service::Sheets,
            Method::POST,
            &["spreadsheets"],
            &[],
            json!({"properties":{"title":validate_title(title)?}}),
            None,
        )?;
        if r["spreadsheetId"].as_str().is_none_or(str::is_empty)
            || r["properties"]["title"] != title
        {
            return Err(uncertain(
                Service::Sheets,
                "missing created spreadsheet or incorrect title",
            ));
        }
        Ok(r)
    }
    pub fn sheet_values(&self, id: &str, a1: &str) -> io::Result<Value> {
        let r = self.get(
            Service::Sheets,
            &["spreadsheets", resource(id)?, "values", range(a1)?],
            &[("majorDimension".into(), "ROWS".into())],
        )?;
        if !r["range"]
            .as_str()
            .and_then(range_start)
            .is_some_and(|start| requested_start_matches(a1, start, false))
        {
            return Err(invalid("Sheets did not return the requested range"));
        }
        Ok(r)
    }
    pub fn write_sheet(
        &self,
        id: &str,
        a1: &str,
        values: &Value,
        append: bool,
    ) -> io::Result<Value> {
        let cells = rows(values)?;
        let a1 = range(a1)?;
        let suffix = if append {
            format!("{a1}:append")
        } else {
            a1.to_owned()
        };
        let mut q = vec![
            ("valueInputOption".into(), "RAW".into()),
            ("includeValuesInResponse".into(), "true".into()),
            (
                "responseValueRenderOption".into(),
                "UNFORMATTED_VALUE".into(),
            ),
        ];
        if append {
            q.push(("insertDataOption".into(), "INSERT_ROWS".into()));
        }
        let r = self.write(
            Service::Sheets,
            if append { Method::POST } else { Method::PUT },
            &["spreadsheets", resource(id)?, "values", &suffix],
            &q,
            json!({"range":a1,"majorDimension":"ROWS","values":values}),
            None,
        )?;
        let result = if append { &r["updates"] } else { &r };
        let updated = result["updatedRange"].as_str().and_then(range_start);
        let returned = result["updatedData"]["range"]
            .as_str()
            .and_then(range_start);
        if r["spreadsheetId"] != id
            || (result.get("spreadsheetId").is_some() && result["spreadsheetId"] != id)
            || !updated.is_some_and(|start| requested_start_matches(a1, start, append))
            || updated != returned
            || !confirmed_cells(cells, &result["updatedData"]["values"])
        {
            return Err(uncertain(
                Service::Sheets,
                "updated cells or spreadsheet differ from the response",
            ));
        }
        Ok(r)
    }
}
