//! Search the consented, local conversation index using the runtime history contract.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::named_params;
use serde_json::{Value, json};

const CANDIDATE_LIMIT: u64 = 600;
/// As long as Orca waits for an index that is to be current.
const FRESHNESS_WAIT: Duration = Duration::from_secs(5);
const PROVIDERS: [&str; 5] = ["claude", "codex", "gemini", "opencode", "copilot"];

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Filters {
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub scope_paths: Vec<String>,
    pub since: Option<String>,
    pub sort: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub query: String,
    pub scope: Option<String>,
    pub freshness: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<f64>,
    #[serde(default)]
    pub filters: Filters,
    pub supported_agents: Option<Vec<String>>,
    pub within: Option<Value>,
}
#[derive(Serialize, Deserialize)]
struct Cursor {
    i: String,
    g: u64,
    o: u64,
    k: String,
}

pub(super) fn stamp(ms: i64) -> Option<String> {
    jiff::Timestamp::from_millisecond(ms)
        .ok()
        .map(|t| format!("{t:.3}"))
}

fn matching_cwds(db: &Connection, scopes: &[String]) -> io::Result<Option<String>> {
    if scopes.is_empty() {
        return Ok(None);
    }
    let dirs = scope_directories(scopes);
    let mut stmt = db
        .prepare("SELECT DISTINCT cwd FROM chats")
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    let mut allowed = Vec::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        let blob: Vec<u8> = row.get(0).map_err(db_err)?;
        let path: OsString = serde_json::from_slice(&blob)?;
        if dirs
            .iter()
            .any(|d| scope_path(Path::new(&path)).starts_with(d))
        {
            allowed.push(String::from_utf8(blob).map_err(io::Error::other)?);
        }
    }
    Ok(Some(serde_json::to_string(&allowed)?))
}

/// Owner-side result rows retain the local chat chosen by the ranking query.
/// A provider session ID can be shared by multiple local conversations.
/// Keep this mapping out of the serialized runtime contract.
pub struct LocalPage {
    pub status: Value,
    pub hits: Vec<(Uuid, Value)>,
}

impl Chats {
    pub fn runtime_search(
        &self,
        req: Request,
        resolved_scope: Option<&[String]>,
    ) -> io::Result<Value> {
        self.search_page(req, resolved_scope, None)
    }

    pub fn local_vault_search(&self, req: Request) -> io::Result<LocalPage> {
        let mut ids = Vec::new();
        let mut status = self.search_page(req, None, Some(&mut ids))?;
        let hits = status
            .get_mut("hits")
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default();
        debug_assert_eq!(ids.len(), hits.len());
        Ok(LocalPage {
            status,
            hits: ids.into_iter().zip(hits).collect(),
        })
    }

    fn search_page(
        &self,
        req: Request,
        resolved_scope: Option<&[String]>,
        mut local_ids: Option<&mut Vec<Uuid>>,
    ) -> io::Result<Value> {
        let start = Instant::now();
        let query = req.query.trim();
        let scope = req.scope.as_deref().unwrap_or("all");
        let sort = req.filters.sort.as_deref().unwrap_or("relevance");
        if !matches!(scope, "all" | "conversation")
            || !matches!(sort, "relevance" | "newest")
            || !matches!(
                req.freshness.as_deref(),
                None | Some("indexed" | "wait-until-current")
            )
            || req.filters.scope_paths.len() > 64
            || req
                .filters
                .scope_paths
                .iter()
                .any(|s| s.is_empty() || s.len() > 4096)
            || req.within.is_some() && !req.filters.scope_paths.is_empty()
        {
            return Err(invalid("Invalid history search filters"));
        }
        let since = req
            .filters
            .since
            .as_deref()
            .map(|s| {
                s.parse::<jiff::Timestamp>()
                    .map(|ts| {
                        let ns = ts.as_nanosecond();
                        (ns.div_euclid(1_000_000) + i128::from(ns.rem_euclid(1_000_000) != 0))
                            as i64
                    })
                    .map_err(|_| invalid("Invalid search cutoff"))
            })
            .transpose()?;
        let limit = req
            .limit
            .filter(|v| v.is_finite() && v.fract() == 0.)
            .unwrap_or(20.)
            .clamp(1., 100.) as u64;
        if req.freshness.as_deref() == Some("wait-until-current") {
            self.index_messages(|_, _| start.elapsed() < FRESHNESS_WAIT)?;
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        if search_control::control(&tx)?.0 != Some(true) {
            return Ok(json!({"kind":"unavailable","reason":"disabled"}));
        }
        if req.within.is_some() && resolved_scope.is_none_or(|scope| scope.is_empty()) {
            return Ok(json!({"kind":"unavailable","reason":"scope-unknown"}));
        }
        let mut providers = Vec::new();
        for name in PROVIDERS {
            if (req.filters.agents.is_empty() || req.filters.agents.iter().any(|p| p == name))
                && req
                    .supported_agents
                    .as_ref()
                    .is_none_or(|xs| xs.iter().any(|p| p == name))
            {
                providers.push(name);
            }
        }
        if providers.is_empty() {
            return Ok(json!({"kind":"unavailable","reason":"unsupported-agent"}));
        }
        let complete = refresh_index(&tx)?;
        let (_, generation, _) = search_control::control(&tx)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS chat_search_identity(id INTEGER PRIMARY KEY CHECK(id=1), token TEXT NOT NULL);
            INSERT OR IGNORE INTO chat_search_identity(id,token) VALUES(1,lower(hex(randomblob(16))));").map_err(db_err)?;
        let incarnation: String = tx
            .query_row(
                "SELECT token FROM chat_search_identity WHERE id=1",
                [],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let mut scopes = resolved_scope.unwrap_or(&req.filters.scope_paths).to_vec();
        scopes.sort();
        scopes.dedup();
        let key =
            serde_json::to_vec(&(query, scope, sort, since, &providers, &scopes, &req.within))?;
        let key = URL_SAFE_NO_PAD
            .encode(ring::digest::digest(&ring::digest::SHA256, &key).as_ref())[..16]
            .to_string();
        let offset = if let Some(s) = req.cursor {
            let cursor = (s.len() <= 1024)
                .then(|| URL_SAFE_NO_PAD.decode(s).ok())
                .flatten()
                .and_then(|bytes| serde_json::from_slice::<Cursor>(&bytes).ok());
            let Some(c) = cursor.filter(|c| c.o <= CANDIDATE_LIMIT + 1) else {
                tx.commit().map_err(db_err)?;
                return Ok(json!({"kind":"malformed-cursor"}));
            };
            if c.g != generation || c.i != incarnation {
                tx.commit().map_err(db_err)?;
                return Ok(
                    json!({"kind":"stale-cursor","generation":generation,"expectedGeneration":c.g}),
                );
            }
            if c.k != key {
                tx.commit().map_err(db_err)?;
                return Ok(json!({"kind":"malformed-cursor"}));
            }
            c.o
        } else {
            0
        };
        let needle: String = query.chars().take(512).collect();
        let query_cut = needle.len() != query.len();
        let phrase = format!("\"{}\"", needle.replace('"', "\"\""));
        let mut hits = Vec::new();
        let mut clipped = false;
        let mut omitted_snippets = 0;
        if needle.chars().any(char::is_alphanumeric) {
            let allowed = matching_cwds(&tx, &scopes)?;
            let agents = serde_json::to_string(&providers)?;
            let mut stmt = tx
                .prepare(&titles::select(&tx, &dated(SEARCH_SQL))?)
                .map_err(db_err)?;
            let mut rows=stmt.query(named_params!{":phrase":phrase,":agents":agents,":cwds":allowed,":since":since,":sort":sort,
                ":candidate_limit":CANDIDATE_LIMIT+1,":limit":limit+1,":offset":offset}).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let cwd: Vec<u8> = row.get(2).map_err(db_err)?;
                let path: OsString = serde_json::from_slice(&cwd)?;
                let name: Option<String> = row.get(3).map_err(db_err)?;
                let first: Option<String> = row.get(4).map_err(db_err)?;
                let title = name
                    .as_deref()
                    .and_then(super::super::vault_titles::display_title)
                    .or_else(|| {
                        first
                            .as_deref()
                            .and_then(super::super::vault_titles::display_title)
                    })
                    .unwrap_or_default();
                let snippet: String = row.get(8).map_err(db_err)?;
                clipped = row.get::<_, u64>(11).map_err(db_err)? > CANDIDATE_LIMIT;
                let supplied = if row.get::<_, bool>(12).map_err(db_err)? {
                    // A windowed excerpt may begin inside a provider-injected context block.
                    None
                } else {
                    let user: bool = row.get(9).map_err(db_err)?;
                    let snippet = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
                    let text = snippet.chars().take(320).collect::<String>();
                    if hits.len() < limit as usize && text.len() != snippet.len() {
                        omitted_snippets += 1;
                    }
                    Some(
                        json!({"snippet":text,"role":if user {"user"} else {"assistant"},"timestamp":stamp(row.get(10).map_err(db_err)?)}),
                    )
                };
                if supplied.is_none() && hits.len() < limit as usize {
                    omitted_snippets += 1;
                }
                if hits.len() < limit as usize
                    && let Some(ids) = local_ids.as_deref_mut()
                {
                    let local: String = row.get(13).map_err(db_err)?;
                    ids.push(local.parse().map_err(io::Error::other)?);
                }
                hits.push(json!({"agent":row.get::<_,String>(0).map_err(db_err)?,"sessionId":row.get::<_,String>(1).map_err(db_err)?,
                    "cwd":path.to_str(),"branch":null,"title":title,"updatedAt":stamp(row.get(5).map_err(db_err)?),
                    "messageCount":row.get::<_,u64>(6).map_err(db_err)?,"score":-row.get::<_,f64>(7).map_err(db_err)?,
                    "source":{"presence":"unverifiable"},"evidence":supplied }));
            }
        }
        let more = hits.len() > limit as usize;
        hits.truncate(limit as usize);
        let next = if more {
            Some(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&Cursor {
                i: incarnation,
                g: generation,
                k: key,
                o: offset + limit,
            })?))
        } else {
            None
        };
        tx.commit().map_err(db_err)?;
        Ok(
            json!({"kind":"results","hits":hits,"page":{"cursor":next,"hasMore":more},"generation":generation,
            "durationMs":start.elapsed().as_millis() as u64,"truncated":{"candidates":clipped,"snippets":omitted_snippets,"query":query_cut,"freshness":!complete}}),
        )
    }
}

// Materialize FTS snippets before using window functions to pick the best matching turn per session.
const SEARCH_SQL: &str = r##"
WITH matches AS MATERIALIZED (
 SELECT t.chat,t.number,t.created,c.provider,coalesce(i.provider_id,c.thread,i.source_id,c.id) native,
        rank AS score,snippet(chat_search_fts,-1,'','','…',18) excerpt,snippet(chat_search_fts,0,'','','…',18) user_excerpt
 FROM chat_search_fts JOIN turns t ON t.number=chat_search_fts.rowid JOIN chats c ON c.id=t.chat
 LEFT JOIN chat_imports i ON i.chat=c.id
 WHERE chat_search_fts MATCH :phrase AND c.provider IN(SELECT value FROM json_each(:agents))
 AND (:cwds IS NULL OR CAST(c.cwd AS TEXT) IN(SELECT value FROM json_each(:cwds)))
 AND (:since IS NULL OR :updated>=:since)
 ORDER BY CASE WHEN :sort='newest' THEN :updated END DESC,
          rank,t.number DESC LIMIT :candidate_limit),
 best AS (SELECT *,row_number() OVER(PARTITION BY provider,native ORDER BY score,number DESC) priority FROM matches),
 totals AS (SELECT chat,sum((prompt!='')+(answer!='')) messages FROM turns
 WHERE chat IN(SELECT chat FROM matches) GROUP BY chat)
SELECT b.provider,b.native,c.cwd,coalesce(:native_title,i.title),
 (SELECT substr(prompt,1,65536) FROM turns x WHERE x.chat=c.id AND prompt!='' ORDER BY number LIMIT 1),
 :updated updated,totals.messages,b.score,b.excerpt,b.excerpt=b.user_excerpt,b.created,(SELECT count(*) FROM matches),
 EXISTS(SELECT 1 FROM json_each('["<system-reminder","<codex_internal_context","<goal_context","<current_datetime","<instructions>","# agents.md instructions"]')
        WHERE instr(lower(CASE WHEN b.excerpt=b.user_excerpt THEN evidence.prompt ELSE evidence.answer END),value)>0), b.chat
 FROM best b JOIN turns evidence ON evidence.number=b.number JOIN chats c ON c.id=b.chat JOIN totals ON totals.chat=c.id LEFT JOIN chat_imports i ON i.chat=c.id
 WHERE priority=1 ORDER BY CASE WHEN :sort='relevance' THEN b.score END,updated DESC,b.provider,b.native
 LIMIT :limit OFFSET :offset"##;
