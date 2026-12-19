use super::*;
pub(super) fn calendar(s: &str) -> io::Result<&str> {
    opaque(s, 512)?;
    if matches!(s, "." | "..") || s.contains(['/', '\\']) {
        Err(invalid("Invalid calendar ID"))
    } else {
        Ok(s)
    }
}
fn date(s: &str) -> io::Result<&str> {
    let b = s.as_bytes();
    if b.len() != 10
        || !b.iter().enumerate().all(|(i, c)| {
            if matches!(i, 4 | 7) {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
    {
        return Err(invalid("Use YYYY-MM-DD for all-day events"));
    }
    let y = s[..4].parse::<u32>().unwrap();
    let m = &s[5..7];
    let d = s[8..].parse::<usize>().unwrap();
    let days = match m {
        "01" | "03" | "05" | "07" | "08" | "10" | "12" => 31,
        "04" | "06" | "09" | "11" => 30,
        "02" => {
            if y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400)) {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    if y == 0 || d == 0 || d > days {
        return Err(invalid("Invalid all-day event date"));
    }
    Ok(s)
}
impl Google {
    pub fn calendars(&self, page: Page<'_>) -> io::Result<Value> {
        self.get(
            Service::Calendar,
            &["users", "me", "calendarList"],
            &page.params("maxResults")?,
        )
    }
    pub fn events(
        &self,
        cal: &str,
        from: Option<&str>,
        to: Option<&str>,
        page: Page<'_>,
    ) -> io::Result<Value> {
        let mut p = page.params("maxResults")?;
        p.extend([
            ("singleEvents".into(), "true".into()),
            ("orderBy".into(), "startTime".into()),
        ]);
        for (k, v) in [("timeMin", from), ("timeMax", to)] {
            if let Some(timestamp) = v {
                p.push((k.into(), opaque(timestamp, 64)?.into()));
            }
        }
        self.get(
            Service::Calendar,
            &["calendars", calendar(cal)?, "events"],
            &p,
        )
    }
    pub fn event(&self, cal: &str, id: &str) -> io::Result<Value> {
        let v = self.get(
            Service::Calendar,
            &["calendars", calendar(cal)?, "events", resource(id)?],
            &[],
        )?;
        if v["id"] != id {
            return Err(invalid("Google Calendar returned another event"));
        }
        Ok(v)
    }
    pub fn create_event(
        &self,
        cal: &str,
        chosen: Option<&str>,
        title: &str,
        start: &str,
        end: &str,
    ) -> io::Result<Value> {
        let cal = calendar(cal)?;
        validate_title(title)?;
        date(start)?;
        date(end)?;
        if end <= start {
            return Err(invalid(
                "All-day event end must be after its start and is exclusive",
            ));
        }
        let id = chosen
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
        if !(5..=512).contains(&id.len())
            || !id
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'v').contains(&c))
        {
            return Err(invalid(
                "Calendar event IDs use 5 to 512 lowercase base32hex characters",
            ));
        }
        let body = json!({"id":id,"summary":title,"start":{"date":start},"end":{"date":end}});
        let matches = |v: &Value| {
            v["id"] == id
                && v["summary"] == title
                && v["start"]["date"] == start
                && v["end"]["date"] == end
                && v["status"] != "cancelled"
        };
        let r = self.write(
            Service::Calendar,
            Method::POST,
            &["calendars", cal, "events"],
            &[("sendUpdates".into(), "none".into())],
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
        if let Ok(v) = self.event(cal, &id)
            && matches(&v)
        {
            return Ok(v);
        }
        Err(uncertain(
            Service::Calendar,
            format!("event {id} could not be confirmed"),
        ))
    }
    pub fn rename_event(&self, cal: &str, id: &str, etag: &str, title: &str) -> io::Result<Value> {
        let r = self.write(
            Service::Calendar,
            Method::PATCH,
            &["calendars", calendar(cal)?, "events", resource(id)?],
            &[("sendUpdates".into(), "none".into())],
            json!({"summary":validate_title(title)?}),
            Some(etag),
        )?;
        if r["id"] != id || r["summary"] != title || !r["etag"].is_string() {
            return Err(uncertain(
                Service::Calendar,
                "unexpected event confirmation",
            ));
        }
        Ok(r)
    }
}
